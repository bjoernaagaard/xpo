use serde_json::json;

use super::{WorkflowStartInput, WorkflowSurveyInput, list_tools};

fn must_ok<T, E: std::fmt::Display>(res: Result<T, E>, context: &str) -> T {
    match res {
        Ok(value) => value,
        Err(err) => panic!("{context}: {err}"),
    }
}

#[test]
fn workflow_survey_and_start_schemas_keep_paths_optional_and_descriptions_distinct() {
    let tools = list_tools().tools;
    for tool_name in ["workflow_survey", "workflow_start"] {
        let Some(tool) = tools.iter().find(|t| t.name == tool_name) else {
            panic!("missing tool {tool_name} in list_tools()");
        };
        let required = tool
            .input_schema
            .get("required")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        assert!(
            required.iter().any(|v| v.as_str() == Some("workflow")),
            "{tool_name} must require `workflow`: {required:?}"
        );
        assert!(
            !required.iter().any(|v| v.as_str() == Some("paths")),
            "{tool_name} must NOT require `paths`: {required:?}"
        );

        let props = tool
            .input_schema
            .get("properties")
            .and_then(|v| v.as_object());
        let Some(props) = props else {
            panic!("{tool_name} schema missing properties");
        };
        let paths_desc = props
            .get("paths")
            .and_then(|v| v.get("description"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let facts_desc = props
            .get("series_facts")
            .and_then(|v| v.get("description"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        assert!(
            paths_desc.contains("Python files"),
            "{tool_name} `paths` description missing or misplaced: {paths_desc:?}"
        );
        assert!(
            facts_desc.contains("series_facts.py") && !facts_desc.contains("Python files"),
            "{tool_name} `series_facts` description wrong or concatenated: {facts_desc:?}"
        );
    }

    let survey: WorkflowSurveyInput = must_ok(
        serde_json::from_value(json!({ "workflow": "time-series" })),
        "WorkflowSurveyInput must deserialize with omitted paths",
    );
    assert!(
        survey.paths.is_empty() && survey.series_facts.is_none(),
        "omitted survey fields should default empty/None"
    );

    let start: WorkflowStartInput = must_ok(
        serde_json::from_value(json!({ "workflow": "time-series" })),
        "WorkflowStartInput must deserialize with omitted paths",
    );
    assert!(
        start.paths.is_empty() && start.series_facts.is_none(),
        "omitted start fields should default empty/None"
    );
}
