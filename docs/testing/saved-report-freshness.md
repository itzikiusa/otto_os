# Freshness evidence for saved reports

Otto displays the producer versions recorded with each report. It cannot
currently attest to the rule package or advisory revision. The following
requirements describe what a producer would have to supply before the
product could show those claims.

| Evidence | What the reader should see |
| --- | --- |
| Package identity | Separate identifiers for rules and advisory data, producer, source and immutable revision. |
| Timing | Last successful activation and most recent attempt, each with a time zone. A failed check leaves the last success unchanged. |
| Availability | Show offline, interrupted, incompatible or unavailable separately. Use stale only when an explicit freshness period has elapsed. |
| Historic report | Keep the versions effective at execution. Never fill missing fields from the installed catalog, a newer report or its date. |

## Distribution and rollback requirements

For content distributed through a CDN, the producer should record the
publisher, declared compatibility, revision and verification result. A
download is pending until its integrity and compatibility checks complete.
Activation should replace the complete set atomically. An interruption or
rejected version leaves the previous usable set selected. A rollback names
both revisions and the reason. If no usable set exists, show unavailable.

A report viewer can verify which fields a saved artifact contains and whether
switching reports preserves them. It cannot establish that the publisher
performed an update or rollback. Those checks require independent producer
records. The offline UI tests exercise the viewer only.
