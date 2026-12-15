//! Read-only preview for a form supplying project, type, summary and description.

use std::collections::HashSet;

use otto_core::{Error, Result};
use serde::Serialize;

use super::{FieldMeta, JiraClient};

#[derive(Serialize)]
pub(crate) struct CreateRequirements {
    description_allowed: bool,
    description_required: bool,
    additional_required: Vec<String>,
}

impl JiraClient {
    pub(crate) async fn create_requirements_opts(
        &self,
        project: &str,
        issue_type: &str,
        refresh: bool,
    ) -> Result<CreateRequirements> {
        let (project, issue_type) = (project.trim(), issue_type.trim());
        if project.is_empty() || issue_type.is_empty() {
            return Err(Error::Invalid(
                "A project and issue type are required".into(),
            ));
        }
        let (kind, fields) = self
            .create_screen_opts(project, issue_type, refresh)
            .await?;
        Ok(project_requirements(&fields, kind.subtask))
    }
}

fn project_requirements(fields: &[FieldMeta], subtask: bool) -> CreateRequirements {
    let mut seen = HashSet::new();
    let mut requirements = CreateRequirements {
        description_allowed: false,
        description_required: false,
        additional_required: Vec::new(),
    };
    for field in fields {
        let required = (field.required && !field.has_default) || (subtask && field.id == "parent");
        match field.id.as_str() {
            "project" | "issuetype" | "summary" => continue,
            "description" => {
                requirements.description_allowed = true;
                requirements.description_required |= required;
                continue;
            }
            _ if !required => continue,
            _ => {}
        }
        let name = field.name.trim();
        let name = if name.is_empty() {
            field.id.as_str()
        } else {
            name
        };
        if seen.insert(name) {
            requirements.additional_required.push(name.to_owned());
        }
    }
    // Checked creation always needs a parent for a subtask, even when the
    // screen does not list the field.
    if subtask && !fields.iter().any(|f| f.id == "parent") && seen.insert("Parent") {
        requirements.additional_required.push("Parent".into());
    }
    requirements
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn required(id: &str, name: &str) -> FieldMeta {
        FieldMeta {
            id: id.into(),
            name: name.into(),
            required: true,
            has_default: false,
            allowed: vec![],
        }
    }

    #[test]
    fn lists_only_unfilled_fields_in_screen_order_once_by_name() {
        let fields = [
            required("project", "Project"),
            required("issuetype", "Type"),
            required("summary", "Title"),
            required("description", "Details"),
            required("customfield_1", "Team"),
            FieldMeta {
                has_default: true,
                ..required("priority", "Priority")
            },
            FieldMeta {
                required: false,
                ..required("parent", "Parent")
            },
            required("labels", "Labels"),
            required("customfield_2", "Team"),
        ];
        assert_eq!(
            json!(project_requirements(&fields, false)),
            json!({
                "description_allowed": true,
                "description_required": true,
                "additional_required": ["Team", "Labels"]
            })
        );
    }

    #[test]
    fn distinguishes_absent_optional_and_defaulted_description() {
        let absent = project_requirements(&[], false);
        assert!(!absent.description_allowed && !absent.description_required);
        assert!(absent.additional_required.is_empty());
        for field in [
            FieldMeta {
                required: false,
                ..required("description", "Details")
            },
            FieldMeta {
                has_default: true,
                ..required("description", "Details")
            },
        ] {
            let result = project_requirements(&[field], false);
            assert!(result.description_allowed && !result.description_required);
            assert!(result.additional_required.is_empty());
        }
    }

    #[test]
    fn subtask_parent_uses_screen_name_even_if_optional_and_has_a_fallback() {
        assert_eq!(
            project_requirements(&[], true).additional_required,
            ["Parent"]
        );
        for required_on_screen in [false, true] {
            let parent = FieldMeta {
                required: required_on_screen,
                ..required("parent", "Parent issue")
            };
            assert_eq!(
                project_requirements(&[parent], true).additional_required,
                ["Parent issue"]
            );
        }
    }
}
