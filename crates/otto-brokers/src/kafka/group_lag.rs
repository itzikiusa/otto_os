//! Total lag per consumer group for the Groups LIST (the detail page keeps
//! [`KafkaClient::describe_group`]). The list computes many groups, so the
//! cluster's partition list is fetched ONCE by the caller and shared, and a
//! group whose lag cannot be computed reads as unknown — never a made-up 0.

use super::{group_offset, is_internal, kerr, KafkaClient, GROUP_TIMEOUT, META_TIMEOUT};
use otto_core::{Error, Result};
use rdkafka::bindings as rd;
use rdkafka::consumer::Consumer;
use rdkafka::topic_partition_list::{Offset, TopicPartitionList};
use std::collections::HashMap;
use std::ffi::{CStr, CString};

/// Outcome of the broker-native `ListConsumerGroupOffsets` (`topics = NULL`)
/// fast path (G20).
enum AllOffsetsProbe {
    /// Broker returned the group's committed non-internal partitions directly.
    Ok(Vec<(String, i32, i64)>),
    /// Broker explicitly denied access (ACL error) — propagate without fallback.
    AuthDenied(Error),
    /// Broker does not support `ListConsumerGroupOffsets` or returned a
    /// transient/protocol error — fall back to the per-partition `OffsetFetch`.
    Fallback,
}

struct QueueGuard(*mut rd::rd_kafka_queue_t);
impl Drop for QueueGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { rd::rd_kafka_queue_destroy(self.0) };
        }
    }
}

struct AdminOptsGuard(*mut rd::rd_kafka_AdminOptions_t);
impl Drop for AdminOptsGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { rd::rd_kafka_AdminOptions_destroy(self.0) };
        }
    }
}

struct ListGroupOffsetsGuard(*mut rd::rd_kafka_ListConsumerGroupOffsets_t);
impl Drop for ListGroupOffsetsGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { rd::rd_kafka_ListConsumerGroupOffsets_destroy(self.0) };
        }
    }
}

struct EventGuard(*mut rd::rd_kafka_event_t);
impl Drop for EventGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { rd::rd_kafka_event_destroy(self.0) };
        }
    }
}

fn is_auth_err(code: rd::rd_kafka_resp_err_t) -> bool {
    matches!(
        code,
        rd::rd_kafka_resp_err_t::RD_KAFKA_RESP_ERR_GROUP_AUTHORIZATION_FAILED
            | rd::rd_kafka_resp_err_t::RD_KAFKA_RESP_ERR_CLUSTER_AUTHORIZATION_FAILED
            | rd::rd_kafka_resp_err_t::RD_KAFKA_RESP_ERR_TOPIC_AUTHORIZATION_FAILED
    )
}

impl KafkaClient {
    /// Query all committed offsets for `group` using Kafka's `OffsetFetch`
    /// all-partitions form (`ListConsumerGroupOffsets` with `partitions = NULL`)
    /// so lag fetches never multiply by `groups × cluster partitions` (G20).
    fn list_all_committed_offsets(&self, group: &str) -> AllOffsetsProbe {
        let Ok(c_group) = CString::new(group) else {
            return AllOffsetsProbe::Fallback;
        };
        let rk = self.consumer.client().native_ptr();
        if rk.is_null() {
            return AllOffsetsProbe::Fallback;
        }
        unsafe {
            let queue = QueueGuard(rd::rd_kafka_queue_new(rk));
            if queue.0.is_null() {
                return AllOffsetsProbe::Fallback;
            }
            let opts = AdminOptsGuard(rd::rd_kafka_AdminOptions_new(
                rk,
                rd::rd_kafka_admin_op_t::RD_KAFKA_ADMIN_OP_LISTCONSUMERGROUPOFFSETS,
            ));
            if opts.0.is_null() {
                return AllOffsetsProbe::Fallback;
            }
            let timeout_ms = GROUP_TIMEOUT.as_millis().min(i32::MAX as u128) as std::ffi::c_int;
            let mut errbuf = [0 as std::ffi::c_char; 256];
            let _ = rd::rd_kafka_AdminOptions_set_request_timeout(
                opts.0,
                timeout_ms,
                errbuf.as_mut_ptr(),
                errbuf.len(),
            );
            // Passing NULL for partitions requests ALL committed offsets for this group.
            let req = ListGroupOffsetsGuard(rd::rd_kafka_ListConsumerGroupOffsets_new(
                c_group.as_ptr(),
                std::ptr::null(),
            ));
            if req.0.is_null() {
                return AllOffsetsProbe::Fallback;
            }
            let mut reqs = [req.0];
            rd::rd_kafka_ListConsumerGroupOffsets(rk, reqs.as_mut_ptr(), 1, opts.0, queue.0);

            let event = EventGuard(rd::rd_kafka_queue_poll(queue.0, timeout_ms));
            if event.0.is_null() {
                return AllOffsetsProbe::Fallback;
            }
            let ev_err = rd::rd_kafka_event_error(event.0);
            if ev_err != rd::rd_kafka_resp_err_t::RD_KAFKA_RESP_ERR_NO_ERROR {
                if is_auth_err(ev_err) {
                    let msg = rd::rd_kafka_event_error_string(event.0);
                    let text = if msg.is_null() {
                        format!("Kafka group authorization failed ({ev_err:?})")
                    } else {
                        CStr::from_ptr(msg).to_string_lossy().into_owned()
                    };
                    return AllOffsetsProbe::AuthDenied(Error::Forbidden(text));
                }
                return AllOffsetsProbe::Fallback;
            }
            let res = rd::rd_kafka_event_ListConsumerGroupOffsets_result(event.0);
            if res.is_null() {
                return AllOffsetsProbe::Fallback;
            }
            let mut cnt: usize = 0;
            let groups_ptr = rd::rd_kafka_ListConsumerGroupOffsets_result_groups(res, &mut cnt);
            if groups_ptr.is_null() || cnt == 0 {
                return AllOffsetsProbe::Ok(Vec::new());
            }
            let group_res = *groups_ptr;
            if group_res.is_null() {
                return AllOffsetsProbe::Fallback;
            }
            let g_err = rd::rd_kafka_group_result_error(group_res);
            if !g_err.is_null() {
                let code = rd::rd_kafka_error_code(g_err);
                if code != rd::rd_kafka_resp_err_t::RD_KAFKA_RESP_ERR_NO_ERROR {
                    if is_auth_err(code) {
                        let msg = rd::rd_kafka_error_string(g_err);
                        let text = if msg.is_null() {
                            format!("Kafka group authorization failed ({code:?})")
                        } else {
                            CStr::from_ptr(msg).to_string_lossy().into_owned()
                        };
                        return AllOffsetsProbe::AuthDenied(Error::Forbidden(text));
                    }
                    return AllOffsetsProbe::Fallback;
                }
            }
            let parts_ptr = rd::rd_kafka_group_result_partitions(group_res);
            if parts_ptr.is_null() {
                return AllOffsetsProbe::Ok(Vec::new());
            }
            let list = &*parts_ptr;
            let n = usize::try_from(list.cnt).unwrap_or(0);
            if n == 0 || list.elems.is_null() {
                return AllOffsetsProbe::Ok(Vec::new());
            }
            let elems = std::slice::from_raw_parts(list.elems, n);
            let mut out = Vec::with_capacity(n);
            for e in elems {
                if e.err != rd::rd_kafka_resp_err_t::RD_KAFKA_RESP_ERR_NO_ERROR || e.offset < 0 {
                    continue;
                }
                if e.topic.is_null() {
                    continue;
                }
                let topic = CStr::from_ptr(e.topic).to_string_lossy();
                if is_internal(&topic) {
                    continue;
                }
                out.push((topic.into_owned(), e.partition, e.offset));
            }
            AllOffsetsProbe::Ok(out)
        }
    }

    /// Every non-internal `(topic, partition)`: the OffsetFetch fallback list
    /// for brokers that do not support all-committed-offsets requests.
    pub fn lag_partitions(&self) -> Result<Vec<(String, i32)>> {
        let md = self
            .consumer
            .fetch_metadata(None, META_TIMEOUT)
            .map_err(kerr)?;
        self.remember_partitions(&md);
        Ok(md
            .topics()
            .iter()
            .filter(|t| !is_internal(t.name()))
            .flat_map(|t| {
                t.partitions()
                    .iter()
                    .map(move |p| (t.name().to_string(), p.id()))
            })
            .collect())
    }

    /// Fetch `group`'s committed offsets without querying watermarks.
    /// Prefers Kafka's broker-native all-committed-offsets request (zero
    /// cluster-partition multiplication) and falls back to explicit-partition
    /// `OffsetFetch` on older brokers while preserving ACL errors (G20).
    pub fn group_committed_offsets(
        &self,
        group: &str,
        parts: &[(String, i32)],
    ) -> Result<Vec<(String, i32, i64)>> {
        match self.list_all_committed_offsets(group) {
            AllOffsetsProbe::Ok(commits) => return Ok(commits),
            AllOffsetsProbe::AuthDenied(err) => return Err(err),
            AllOffsetsProbe::Fallback => {}
        }
        self.committed_offsets_for_parts(group, parts)
    }

    /// Like [`Self::group_committed_offsets`], but fetches `lag_partitions()`
    /// lazily into `parts_cache` ONLY when the broker falls back from
    /// `ListConsumerGroupOffsets` (`partitions = NULL`). Avoids fetching
    /// cluster-wide partition metadata for a single group detail or alert sweep.
    pub fn group_committed_offsets_lazy(
        &self,
        group: &str,
        parts_cache: &mut Option<Vec<(String, i32)>>,
    ) -> Result<Vec<(String, i32, i64)>> {
        match self.list_all_committed_offsets(group) {
            AllOffsetsProbe::Ok(commits) => return Ok(commits),
            AllOffsetsProbe::AuthDenied(err) => return Err(err),
            AllOffsetsProbe::Fallback => {}
        }
        let parts = match parts_cache {
            Some(p) => p.as_slice(),
            None => {
                let fetched = self.lag_partitions()?;
                parts_cache.insert(fetched).as_slice()
            }
        };
        self.committed_offsets_for_parts(group, parts)
    }

    fn committed_offsets_for_parts(
        &self,
        group: &str,
        parts: &[(String, i32)],
    ) -> Result<Vec<(String, i32, i64)>> {
        if parts.is_empty() {
            return Ok(Vec::new());
        }
        let mut tpl = TopicPartitionList::new();
        for (t, p) in parts {
            let _ = tpl.add_partition(t, *p);
        }
        let committed = self.with_group_consumer(group, |c| {
            c.committed_offsets(tpl, GROUP_TIMEOUT).map_err(kerr)
        })?;
        Ok(committed
            .elements()
            .iter()
            .filter_map(|e| match e.offset() {
                Offset::Offset(o) if o >= 0 => Some((e.topic().to_string(), e.partition(), o)),
                _ => None,
            })
            .collect())
    }

    /// `group`'s total lag over `parts` (committed offsets, then one batched
    /// watermark pass). `Ok(None)` when the group has no committed offset at
    /// all; an unreadable watermark is an error, so the caller shows "—".
    pub fn group_total_lag(&self, group: &str, parts: &[(String, i32)]) -> Result<Option<i64>> {
        let commits = self.group_committed_offsets(group, parts)?;
        if commits.is_empty() {
            return Ok(None);
        }
        let targets: Vec<(&str, i32)> = commits.iter().map(|(t, p, _)| (t.as_str(), *p)).collect();
        let wm = self.batch_watermarks(&targets);
        sum_group_lag(&commits, &wm)
    }
}

/// Sum of per-partition lag (same clamp as the detail page's
/// [`group_offset`]); any partition without a watermark fails the whole sum.
pub(crate) fn sum_group_lag(
    commits: &[(String, i32, i64)],
    wm: &HashMap<(String, i32), (i64, i64)>,
) -> Result<Option<i64>> {
    if commits.is_empty() {
        return Ok(None);
    }
    commits
        .iter()
        .try_fold(0i64, |sum, (t, p, cur)| {
            Ok(sum + group_offset(t, *p, *cur, wm)?.lag)
        })
        .map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wm(entries: &[(&str, i32, i64, i64)]) -> HashMap<(String, i32), (i64, i64)> {
        entries
            .iter()
            .map(|&(t, p, lo, hi)| ((t.to_string(), p), (lo, hi)))
            .collect()
    }

    #[test]
    fn group_lag_sums_partitions_and_clamps_negative() {
        let commits = vec![
            ("a".to_string(), 0, 90),
            ("a".to_string(), 1, 10),
            // Committed past the high watermark (truncated log): 0, not -5.
            ("b".to_string(), 0, 25),
        ];
        let w = wm(&[("a", 0, 0, 100), ("a", 1, 0, 10), ("b", 0, 0, 20)]);
        assert_eq!(sum_group_lag(&commits, &w).unwrap(), Some(10));
    }

    #[test]
    fn group_lag_missing_watermark_is_unknown_not_zero() {
        let commits = vec![("a".to_string(), 0, 5), ("a".to_string(), 1, 5)];
        let w = wm(&[("a", 0, 0, 5)]);
        assert!(sum_group_lag(&commits, &w).is_err());
    }

    #[test]
    fn group_lag_without_commits_is_none() {
        assert_eq!(sum_group_lag(&[], &HashMap::new()).unwrap(), None);
    }
}
