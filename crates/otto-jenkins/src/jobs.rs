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

use serde::{Deserialize, Serialize};

use crate::builds::{BuildSummary, RawBuild};
use crate::client::{job_path, JResult, JenkinsClient};

/// Children read per level.
pub const MAX_JOBS: usize = 500;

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
    /// The newest build (none for a folder or a job that never ran): what the
    /// console opens on (the most recent failed or running build).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_build: Option<BuildSummary>,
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

/// The `tree=` value for `depth` nested levels (1 = direct children only).
fn tree_param(depth: u8) -> String {
    let fields = "_class,name,color,lastBuild[number,result,building,timestamp,duration]";
    let mut t = format!("jobs[{fields}]{{0,{MAX_JOBS}}}");
    for _ in 1..depth.max(1) {
        t = format!("jobs[{fields},{}]{{0,{MAX_JOBS}}}", t);
    }
    t
}

fn convert(parent: &str, raw: RawJob) -> JobNode {
    let full_name = if parent.is_empty() {
        raw.name.clone()
    } else {
        format!("{parent}/{}", raw.name)
    };
    let kind = JobKind::from_class(&raw.class);
    // `None` past the last loaded level: unknown, not empty.
    let children = raw
        .jobs
        .map(|list| list.into_iter().map(|j| convert(&full_name, j)).collect());
    JobNode {
        name: raw.name,
        full_name,
        kind,
        class: raw.class,
        color: raw.color,
        children,
        last_build: raw.last_build.map(Into::into),
    }
}

/// The jobs under `folder` (`None` = the controller root), `depth` levels
/// deep (1–4) in ONE request. Multibranch children are its branches / PRs.
pub async fn job_tree(c: &JenkinsClient, folder: Option<&str>, depth: u8) -> JResult<Vec<JobNode>> {
    let depth = depth.clamp(1, 4);
    let base = folder.map(job_path).unwrap_or_default();
    let list: RawList = c
        .get_json(&format!("{base}api/json?tree={}", tree_param(depth)))
        .await?;
    let parent = folder.unwrap_or("").trim_matches('/');
    Ok(list.jobs.into_iter().map(|j| convert(parent, j)).collect())
}

/// Whether the controller's user may start `job` (Job/Build): Jenkins draws
/// the Build Now / Build with Parameters link (`build?delay=0sec`; a
/// multibranch project's Scan link is `build?delay=0`) only with it. A GET
/// of `{job}/build` can't tell: a parameterized job answers 405 to everyone.
pub async fn can_build(c: &JenkinsClient, job: &str) -> JResult<bool> {
    Ok(c.get(&job_path(job))
        .await?
        .text()
        .contains("build?delay=0"))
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
        .get_json(&format!(
            "{}api/json?tree=property[parameterDefinitions[name,type,description,defaultParameterValue[value],choices]]",
            job_path(job)
        ))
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
        assert_eq!(tree_param(1), format!("jobs[{f}]{{0,500}}"));
        assert_eq!(
            tree_param(2),
            format!("jobs[{f},jobs[{f}]{{0,500}}]{{0,500}}")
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
