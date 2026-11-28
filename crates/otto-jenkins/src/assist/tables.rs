//! The Declarative grammar the controller does not list: its sections and the
//! fields of directives whose values the linter names
//! (pipeline syntax page, https://www.jenkins.io/doc/book/pipeline/syntax/).
//! Option, agent, `when`, `post`, trigger, parameter and tool names
//! themselves come from the controller's catalogue (`catalog::Directives`).

/// `pipeline { … }` sections and directives.
pub const PIPELINE: &[(&str, &str)] = &[
    ("agent", "Where the pipeline runs"),
    ("environment", "Environment variables for every stage"),
    ("options", "Pipeline options"),
    ("parameters", "Build parameters"),
    ("triggers", "When the pipeline runs by itself"),
    ("tools", "Tools put on the PATH"),
    ("libraries", "Shared libraries to load"),
    ("stages", "The stages"),
    ("post", "Steps that run after the stages"),
];

/// `stage('…') { … }` sections and directives.
pub const STAGE: &[(&str, &str)] = &[
    ("steps", "The steps of this stage"),
    ("agent", "Where this stage runs"),
    ("environment", "Environment variables for this stage"),
    ("options", "Stage options"),
    ("when", "Run this stage only when…"),
    ("input", "Ask a person before this stage runs"),
    ("tools", "Tools put on the PATH"),
    ("post", "Steps that run after this stage"),
    ("stages", "Sequential stages inside this stage"),
    ("parallel", "Stages that run in parallel"),
    ("matrix", "Run the stages for each combination of axes"),
    ("failFast", "Stop the other parallel stages when one fails"),
];

/// `matrix { … }` sections.
pub const MATRIX: &[(&str, &str)] = &[
    ("axes", "The axes to combine"),
    ("excludes", "Combinations to skip"),
    ("stages", "The stages run for each combination"),
    ("agent", "Where each combination runs"),
    ("options", "Options for each combination"),
    ("when", "Run a combination only when…"),
    ("environment", "Environment variables"),
    ("post", "Steps after each combination"),
    ("tools", "Tools put on the PATH"),
    ("input", "Ask a person before each combination"),
];

/// Fields of the block agent types.
pub const AGENT_FIELDS: &[(&str, &[&str])] = &[
    ("node", &["label", "customWorkspace"]),
    (
        "docker",
        &[
            "image",
            "args",
            "alwaysPull",
            "customWorkspace",
            "label",
            "registryCredentialsId",
            "registryUrl",
            "reuseNode",
        ],
    ),
    (
        "dockerfile",
        &[
            "filename",
            "dir",
            "additionalBuildArgs",
            "args",
            "customWorkspace",
            "label",
            "registryCredentialsId",
            "registryUrl",
            "reuseNode",
        ],
    ),
    (
        "kubernetes",
        &[
            "yaml",
            "yamlFile",
            "inheritFrom",
            "defaultContainer",
            "cloud",
            "label",
            "namespace",
            "customWorkspace",
        ],
    ),
];

/// Named parameters of the parameter types.
pub const PARAMETER_FIELDS: &[(&str, &[&str])] = &[
    ("string", &["name", "defaultValue", "description", "trim"]),
    ("text", &["name", "defaultValue", "description", "trim"]),
    ("booleanParam", &["name", "defaultValue", "description"]),
    ("choice", &["name", "choices", "description"]),
    ("password", &["name", "defaultValue", "description"]),
    (
        "credentials",
        &[
            "name",
            "credentialType",
            "defaultValue",
            "required",
            "description",
        ],
    ),
    ("file", &["name", "description"]),
    ("run", &["name", "projectName", "filter", "description"]),
];

/// Named parameters of `when` conditions.
pub const WHEN_FIELDS: &[(&str, &[&str])] = &[
    ("branch", &["pattern", "comparator"]),
    ("tag", &["pattern", "comparator"]),
    ("environment", &["name", "value"]),
    ("equals", &["expected", "actual"]),
    ("changeset", &["pattern", "caseSensitive", "comparator"]),
    (
        "changeRequest",
        &[
            "id",
            "target",
            "branch",
            "fork",
            "url",
            "title",
            "author",
            "authorDisplayName",
            "authorEmail",
            "comparator",
        ],
    ),
    ("triggeredBy", &["cause", "detail"]),
];

/// `when` options (not conditions).
pub const WHEN_OPTIONS: &[&str] = &["beforeAgent", "beforeInput", "beforeOptions"];

/// Named parameters of options that are not steps, and of `logRotator`.
pub const OPTION_FIELDS: &[(&str, &[&str])] = &[
    ("disableConcurrentBuilds", &["abortPrevious"]),
    ("preserveStashes", &["buildCount"]),
    ("durabilityHint", &["hint"]),
    ("rateLimitBuilds", &["throttle"]),
    (
        "logRotator",
        &[
            "numToKeepStr",
            "daysToKeepStr",
            "artifactNumToKeepStr",
            "artifactDaysToKeepStr",
        ],
    ),
];

/// Fields of a stage's `input { … }`.
pub const INPUT_FIELDS: &[&str] = &[
    "message",
    "id",
    "ok",
    "submitter",
    "submitterParameter",
    "parameters",
];

/// Fields of `triggers { upstream(…) }`.
pub const UPSTREAM_FIELDS: &[&str] = &["upstreamProjects", "threshold"];

pub fn fields(
    table: &'static [(&str, &'static [&'static str])],
    name: &str,
) -> &'static [&'static str] {
    table
        .iter()
        .find(|(n, _)| *n == name)
        .map_or(&[], |(_, f)| f)
}
