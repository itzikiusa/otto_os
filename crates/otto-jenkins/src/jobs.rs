//! The job tree: folders, multibranch projects, their branches / PRs, and
//! plain jobs. One request per call: `tree=jobs[…,jobs[…]]` nested to the
//! asked depth, each level capped at [`MAX_JOBS`].
//!
//! `_class` names read live on the harness (2.580.3): folder
//! `com.cloudbees.hudson.plugins.folder.Folder`, multibranch
//! `org.jenkinsci.plugins.workflow.multibranch.WorkflowMultiBranchProject`,
//! pipeline / branch `org.jenkinsci.plugins.workflow.job.WorkflowJob`.
//! Organization folders (`jenkins.branch.OrganizationFolder`) come from
//! branch-api's source, not from a live controller.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::builds::{BuildSummary, RawBuild};
use crate::client::{job_path, JResult, JenkinsClient};

/// Children read per level.
pub const MAX_JOBS: usize = 500;
/// How long a job tree answer is shared (a click back and forth, two windows).
const TREE_TTL: Duration = Duration::from_secs(5);
/// How long whether the user may build a job is kept: it costs the job's
/// whole HTML page, and a permission rarely changes.
const CAN_BUILD_TTL: Duration = Duration::from_secs(10 * 60);
/// How long a job's parameter definitions are kept (they change when a
/// build of a changed Jenkinsfile runs).
const PARAMS_TTL: Duration = Duration::from_secs(60);

fn is_false(b: &bool) -> bool {
    !*b
}

/// What a job-tree node is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    Folder,
    Multibranch,
    OrgFolder,
    Pipeline,
    Freestyle,
    Other,
}

impl JobKind {
    pub fn from_class(class: &str) -> Self {
        match class {
            "com.cloudbees.hudson.plugins.folder.Folder" => Self::Folder,
            "org.jenkinsci.plugins.workflow.multibranch.WorkflowMultiBranchProject" => {
                Self::Multibranch
            }
            "jenkins.branch.OrganizationFolder" => Self::OrgFolder,
            "org.jenkinsci.plugins.workflow.job.WorkflowJob" => Self::Pipeline,
            "hudson.model.FreeStyleProject" => Self::Freestyle,
            _ => Self::Other,
        }
    }

    /// Holds other jobs (expandable in the tree).
    pub fn is_container(self) -> bool {
        matches!(self, Self::Folder | Self::Multibranch | Self::OrgFolder)
    }
}

/// One node of the job tree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobNode {
    pub name: String,
    /// Slash-separated path from the root (`team/svc/main`); what every other
    /// call takes as `job`.
    pub full_name: String,
    pub kind: JobKind,
    /// The `_class` as Jenkins sent it.
    pub class: String,
    /// Jenkins' ball colour (`blue`, `red_anime`, `notbuilt`, …); none for folders.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Children when the depth reached them; `None` when not loaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children: Option<Vec<JobNode>>,
    /// `true` when Jenkins has more direct children beyond the loaded slice.
    #[serde(default, skip_serializing_if = "is_false")]
    pub children_has_more: bool,
    /// Offset to request next for this folder's remaining children.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub children_next_offset: Option<usize>,
    /// The newest build (none for a folder or a job that never ran): what the
    /// console opens on (the most recent failed or running build).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_build: Option<BuildSummary>,
}

/// One page of jobs under a folder (or controller root), with continuation metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobPage {
    pub jobs: Vec<JobNode>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<usize>,
}

#[derive(Deserialize)]
struct RawJob {
    #[serde(rename = "_class", default)]
    class: String,
    name: String,
    #[serde(default)]
    color: Option<String>,
    #[serde(default)]
    jobs: Option<Vec<RawJob>>,
    #[serde(default, rename = "lastBuild")]
    last_build: Option<RawBuild>,
}

#[derive(Deserialize)]
struct RawList {
    #[serde(default)]
    jobs: Vec<RawJob>,
}

/// The `tree=` value for `depth` nested levels (1 = direct children only),
/// requesting one extra sentinel item per level so callers know when more
/// children exist beyond the slice.
fn tree_param_paged(depth: u8, offset: usize, limit: usize) -> String {
    let fields = "_class,name,color,lastBuild[number,result,building,timestamp,duration]";
    let depth = depth.max(1);
    let inner_end = MAX_JOBS + 1;
    let outer_end = offset.saturating_add(limit).saturating_add(1);
    if depth == 1 {
        return format!("jobs[{fields}]{{{offset},{outer_end}}}");
    }
    let mut t = format!("jobs[{fields}]{{0,{inner_end}}}");
    for _ in 2..depth {
        t = format!("jobs[{fields},{t}]{{0,{inner_end}}}");
    }
    format!("jobs[{fields},{t}]{{{offset},{outer_end}}}")
}

fn convert(parent: &str, raw: RawJob) -> JobNode {
    let full_name = if parent.is_empty() {
        raw.name.clone()
    } else {
        format!("{parent}/{}", raw.name)
    };
    let kind = JobKind::from_class(&raw.class);
    // `None` past the last loaded level: unknown, not empty.
    let (children, children_has_more, children_next_offset) = match raw.jobs {
        Some(mut list) => {
            let has_more = list.len() > MAX_JOBS;
            if has_more {
                list.truncate(MAX_JOBS);
            }
            let kids = list.into_iter().map(|j| convert(&full_name, j)).collect();
            (Some(kids), has_more, has_more.then_some(MAX_JOBS))
        }
        None => (None, false, None),
    };
    JobNode {
        name: raw.name,
        full_name,
        kind,
        class: raw.class,
        color: raw.color,
        children,
        children_has_more,
        children_next_offset,
        last_build: raw.last_build.map(Into::into),
    }
}

/// One page of jobs under `folder` (`None` = the controller root), `depth`
/// levels deep (1–4) starting at `offset` (at most `limit` direct children).
pub async fn job_tree_page(
    c: &JenkinsClient,
    folder: Option<&str>,
    depth: u8,
    offset: usize,
    limit: usize,
) -> JResult<JobPage> {
    let depth = depth.clamp(1, 4);
    let limit = limit.clamp(1, MAX_JOBS);
    let base = folder.map(job_path).unwrap_or_default();
    let mut list: RawList = c
        .get_json_shared(
            &format!(
                "{base}api/json?tree={}",
                tree_param_paged(depth, offset, limit)
            ),
            TREE_TTL,
        )
        .await?;
    let has_more = list.jobs.len() > limit;
    if has_more {
        list.jobs.truncate(limit);
    }
    let parent = folder.unwrap_or("").trim_matches('/');
    let jobs = list.jobs.into_iter().map(|j| convert(parent, j)).collect();
    Ok(JobPage {
        jobs,
        has_more,
        next_offset: has_more.then_some(offset.saturating_add(limit)),
    })
}

/// The jobs under `folder` (`None` = the controller root), `depth` levels
/// deep (1–4) in ONE request. Multibranch children are its branches / PRs.
pub async fn job_tree(c: &JenkinsClient, folder: Option<&str>, depth: u8) -> JResult<Vec<JobNode>> {
    Ok(job_tree_page(c, folder, depth, 0, MAX_JOBS).await?.jobs)
}

/// Whether the controller's user may start `job` (Job/Build): Jenkins draws
/// the Build Now / Build with Parameters link (`build?delay=0sec`; a
/// multibranch project's Scan link is `build?delay=0`) only with it. A GET
/// of `{job}/build` can't tell: a parameterized job answers 405 to everyone.
pub async fn can_build(c: &JenkinsClient, job: &str) -> JResult<bool> {
    let path = job_path(job);
    let key = format!("{path}#can_build");
    let yes = c
        .shared(&key, CAN_BUILD_TTL, |c| async move {
            let page = c.get(&path).await?;
            Ok(vec![u8::from(page.text().contains("build?delay=0"))])
        })
        .await?;
    Ok(yes.first() == Some(&1))
}

/// One parameter a job declares (the Build form's fields).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParamDef {
    pub name: String,
    /// `string`, `text`, `boolean`, `choice`, `password`, or Jenkins'
    /// own type name for anything else.
    pub kind: String,
    pub description: String,
    /// Never set for a password parameter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub choices: Vec<String>,
}

fn param_kind(type_name: &str) -> String {
    match type_name {
        "StringParameterDefinition" => "string",
        "TextParameterDefinition" => "text",
        "BooleanParameterDefinition" => "boolean",
        "ChoiceParameterDefinition" => "choice",
        "PasswordParameterDefinition" => "password",
        other => other,
    }
    .to_string()
}

/// The parameters `job` declares. Empty for an unparameterized job — and for
/// a Pipeline that has never run (Jenkins learns its `parameters {}` on the
/// first build).
pub async fn parameters(c: &JenkinsClient, job: &str) -> JResult<Vec<ParamDef>> {
    use serde_json::Value;
    let v: Value = c
        .get_json_shared(
            &format!(
                "{}api/json?tree=property[parameterDefinitions[name,type,description,defaultParameterValue[value],choices]]",
                job_path(job)
            ),
            PARAMS_TTL,
        )
        .await?;
    let defs = v
        .get("property")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(|p| {
            p.get("parameterDefinitions")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        });
    Ok(defs
        .map(|d| {
            let kind = param_kind(d.get("type").and_then(Value::as_str).unwrap_or_default());
            let str_of = |k: &str| {
                d.get(k)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            ParamDef {
                name: str_of("name"),
                description: str_of("description"),
                default: if kind == "password" {
                    None
                } else {
                    d.pointer("/defaultParameterValue/value").cloned()
                },
                choices: d
                    .get("choices")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c.as_str().map(str::to_string))
                    .collect(),
                kind,
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_param_nests_per_level() {
        let f = "_class,name,color,lastBuild[number,result,building,timestamp,duration]";
        assert_eq!(tree_param_paged(1, 0, 500), format!("jobs[{f}]{{0,501}}"));
        assert_eq!(
            tree_param_paged(2, 0, 500),
            format!("jobs[{f},jobs[{f}]{{0,501}}]{{0,501}}")
        );
        assert_eq!(
            tree_param_paged(1, 500, 500),
            format!("jobs[{f}]{{500,1001}}")
        );
    }

    #[test]
    fn classes_map_to_kinds_and_full_names_nest() {
        let raw: RawList = serde_json::from_str(
            r#"{"jobs":[{"_class":"com.cloudbees.hudson.plugins.folder.Folder","name":"team","jobs":[
                {"_class":"org.jenkinsci.plugins.workflow.job.WorkflowJob","name":"app","color":"red",
                 "lastBuild":{"number":7,"result":"FAILURE","building":false,"timestamp":5,"duration":9}},
                {"_class":"org.jenkinsci.plugins.workflow.multibranch.WorkflowMultiBranchProject","name":"svc"}]}]}"#,
        )
        .unwrap();
        let tree: Vec<JobNode> = raw.jobs.into_iter().map(|j| convert("", j)).collect();
        assert_eq!(tree[0].kind, JobKind::Folder);
        let kids = tree[0].children.as_ref().unwrap();
        assert_eq!(kids[0].full_name, "team/app");
        assert_eq!(kids[0].kind, JobKind::Pipeline);
        let last = kids[0].last_build.as_ref().unwrap();
        assert_eq!((last.number, last.result.as_deref()), (7, Some("FAILURE")));
        assert!(tree[0].last_build.is_none(), "a folder has no build");
        assert_eq!(kids[1].kind, JobKind::Multibranch);
        assert!(kids[1].children.is_none(), "not loaded is not empty");
    }
}
