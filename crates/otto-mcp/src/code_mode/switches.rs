//! CP24b. This is the human configuration catalog. Never return disabled
//! operations to the model or supply this catalog to the program interpreter.
use super::{discover, native, rest::RestCatalog};
use crate::outward::otto_tool_specs_cached;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize, Default)]
#[serde(rename_all = "lowercase")]
enum ToolSource {
    #[default]
    All,
    Builtins,
    Ui,
    Native,
    Rest,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FindTools {
    queries: Vec<String>,
    #[serde(default)]
    source: ToolSource,
    #[serde(default)]
    offset: usize,
}

impl FindTools {
    pub async fn search(self, rest: &RestCatalog) -> Result<Value, String> {
        use ToolSource::*;
        let args = json!({"queries": self.queries, "offset": self.offset});
        let page =
            discover(&args, async {
                let mut tools = Vec::new();
                if matches!(self.source, All | Builtins | Ui) {
                    tools.extend(
                        otto_tool_specs_cached()
                            .iter()
                            .filter(|t| {
                                !matches!(self.source, Ui)
                                    || t["name"]
                                        .as_str()
                                        .is_some_and(|n| n.starts_with("otto.ui_"))
                            })
                            .cloned(),
                    );
                }
                if matches!(self.source, All | Native) {
                    tools.extend(native::TOOLS.iter().map(
                        |(name, description, _)| json!({"name":name,"description":description}),
                    ));
                }
                if matches!(self.source, All | Rest) {
                    // `FindTools::search` only returns tool names/groups (never schemas);
                    // pass lightweight `{name, description}` entries instead of constructing
                    // ~900 full JSON Schema objects per keystroke.
                    tools.extend(rest.operations().map(|(key, method, path)| {
                        json!({
                            "name": format!("otto.{key}"),
                            "description": format!("{method} {path}"),
                        })
                    }));
                }
                Ok(tools)
            })
            .await?;
        let names: Vec<_> = page["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| t["name"].as_str())
            .collect();

        Ok(json!({"names": names, "total":page["total"], "next_offset":page["next_offset"]}))
    }
}
