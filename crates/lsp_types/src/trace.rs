use serde::Deserialize;
use serde::Serialize;

#[derive(Debug, Eq, PartialEq, Clone, Deserialize, Serialize)]
pub struct SetTraceParams {
    /// The new value that should be assigned to the trace setting.
    pub value: TraceValue,
}

/// Verbosity of `LogTrace` reporting; set at initialization, changed later via `SetTrace`.
#[derive(Debug, Eq, PartialEq, Clone, Copy, Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum TraceValue {
    /// The server should not send any `$/logTrace` notification.
    #[default]
    Off,
    /// The server should not add the 'verbose' field in the `LogTraceParams`.
    Messages,
    Verbose,
}

#[derive(Debug, Eq, PartialEq, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogTraceParams {
    /// The message to be logged.
    pub message: String,
    /// Additional information that can be computed if the `trace` configuration
    /// is set to `'verbose'`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verbose: Option<String>,
}

#[cfg(test)]
mod tests {

    use super::LogTraceParams;
    use super::SetTraceParams;
    use super::TraceValue;
    use crate::tests::test_serialization;

    #[test]
    fn set_trace_params() {
        test_serialization(&SetTraceParams { value: TraceValue::Off }, r#"{"value":"off"}"#);
    }

    #[test]
    fn log_trace_params() {
        test_serialization(&LogTraceParams { message: "message".into(), verbose: None }, r#"{"message":"message"}"#);

        test_serialization(
            &LogTraceParams { message: "message".into(), verbose: Some("verbose".into()) },
            r#"{"message":"message","verbose":"verbose"}"#,
        );
    }

    #[test]
    fn trace_value() {
        test_serialization(
            &vec![TraceValue::Off, TraceValue::Messages, TraceValue::Verbose],
            r#"["off","messages","verbose"]"#,
        );
    }
}
