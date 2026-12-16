//! Signed client and single-installation MCP bridge. A model cannot select
//! another installation, register code, change consent, or request a key.
use super::*;
use std::io::{self, BufRead, Read, Write};

const DISCOVERY: &str = "/api/v1/installations/capabilities";
const MAX_LINE: u64 = 64 * 1024;

#[derive(serde::Deserialize)]
struct Services {
    services: Vec<Service>,
}
#[derive(serde::Deserialize)]
struct Service {
    installation: InstallationId,
    name: String,
    state: String,
    tools: Vec<String>,
}
#[derive(serde::Deserialize)]
struct Answer {
    output: Json,
    failed: bool,
}

impl Tenant<'_> {
    fn tools(&self, id: &InstallationId) -> Result<Vec<String>, CliError> {
        let (list, _): (Services, _) = self.get(DISCOVERY)?;
        let service = list
            .services
            .into_iter()
            .find(|s| s.installation == *id && s.state == "ready")
            .ok_or_else(|| CliError::Refused("sidecar unavailable".into()))?;
        if service.tools.is_empty()
            || service.tools.len() > 16
            || !service
                .tools
                .iter()
                .all(|s| stratum_node_core::valid_tool_name(s))
        {
            return Err(CliError::Refused("bad service descriptor".into()));
        }
        Ok(service.tools)
    }
    fn invoke(
        &self,
        id: &InstallationId,
        tool: &str,
        arguments: &Json,
        operation: &OperationId,
    ) -> Result<Answer, CliError> {
        if !stratum_node_core::valid_tool_name(tool) || !arguments.is_object() {
            return Err(CliError::Usage(
                "expected a tool name and a JSON object".into(),
            ));
        }
        let body = to_body(&json!({"operation_id":operation,"tool":tool,"arguments":arguments}))?;
        self.post(&format!("{INSTALLATIONS}/{id}/invoke"), &body)
            .map(|(a, _)| a)
    }
}

/// Desired state for a consented sidecar.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum ServiceAction {
    /// Enable supervision.
    Start,
    /// Revoke current leases and pause supervision.
    Stop,
}

impl Session {
    /// List the caller's sidecars. Stopped or unhealthy services expose no tools.
    ///
    /// # Errors
    /// Authentication, transport, protocol and output errors.
    pub fn app_capabilities(&self, target: &GateTarget) -> Result<u8, CliError> {
        self.with_tenant(target, |t| {
            let (list, raw): (Services, _) = t.get(DISCOVERY)?;
            self.output().json(&raw)?;
            if list.services.is_empty() {
                self.output().line("No active sidecar installations")?;
            }
            for s in list.services {
                self.output().line(&format!(
                    "{}  {}  {}  {}",
                    s.installation,
                    sanitize(&s.state),
                    sanitize(&s.name),
                    sanitize(&s.tools.join(", "))
                ))?;
            }
            Ok(exit::OK)
        })
    }

    /// Change a service's desired state. Stopping keeps its grant and pod data.
    ///
    /// # Errors
    /// Confirmation, authentication, transport and protocol errors.
    pub fn app_service(
        &self,
        target: &GateTarget,
        id: &InstallationId,
        state: ServiceAction,
        operation: Option<&str>,
        confirmation: Confirmation,
    ) -> Result<u8, CliError> {
        let running = matches!(state, ServiceAction::Start);
        let op = operation_id(operation)?;
        self.with_tenant(target, |t| {
            let action = if running { "start" } else { "stop" };
            if !self.confirmed(&format!("{action} sidecar {id}?"), confirmation)? {
                return Err(CliError::NotConfirmed);
            }
            t.note_operation(&op, "")?;
            let body = to_body(&json!({"operation_id":op,"running":running}))?;
            let (value, _): (Json, _) = t.post(&format!("{INSTALLATIONS}/{id}/service"), &body)?;
            if value["running"] != running || value["installation"] != id.to_string() {
                return Err(CliError::Refused("unexpected service receipt".into()));
            }
            self.output().json(&value)?;
            self.output().line(&format!("{id}  {action} requested"))?;
            Ok(exit::OK)
        })
    }

    /// Invoke one named tool. Reads at most 16 KiB of JSON from standard input.
    ///
    /// # Errors
    /// Invalid input, transport, authorisation and delivery errors.
    pub fn app_invoke(
        &self,
        target: &GateTarget,
        id: &InstallationId,
        tool: &str,
        operation: Option<&str>,
    ) -> Result<u8, CliError> {
        let op = operation_id(operation)?;
        let mut bytes = Vec::new();
        io::stdin()
            .take(16385)
            .read_to_end(&mut bytes)
            .map_err(|e| local(&e))?;
        if bytes.len() > 16384 {
            return Err(CliError::Usage("arguments exceed 16 KiB".into()));
        }
        let args: Json = serde_json::from_slice(&bytes)
            .map_err(|_| CliError::Usage("expected JSON on stdin".into()))?;
        self.with_tenant(target, |t| {
            self.output().note(&format!(
                "operation id: {op} (a repeated operation will not be executed again)"
            ))?;
            if tool.starts_with("shared_") {
                self.output().note(super::PROVIDER_NOTICE)?;
            }
            let answer = t.invoke(id, tool, &args, &op)?;
            self.output()
                .json(&json!({"output":answer.output,"failed":answer.failed,"operation_id":op}))?;
            self.output().line(&sanitize(&answer.output.to_string()))?;
            Ok(if answer.failed {
                exit::FAILURE
            } else {
                exit::OK
            })
        })
    }

    /// Serve MCP stdio for one explicitly selected installation. Treat the
    /// channel as authority to invoke every tool of this installation.
    ///
    /// # Errors
    /// Key, transport, framing or I/O errors.
    pub fn app_mcp(&self, target: &GateTarget, id: &InstallationId) -> Result<u8, CliError> {
        self.with_tenant(target, |tenant| {
            serve(io::stdin().lock(), io::stdout().lock(), |name, args| {
                if let Some(tool) = name {
                    let reply = tenant.invoke(id, tool, &args, &operation_id(None)?)?;
                    if !reply.failed && tool.starts_with("shared_")
                        && args["stratum_provider"]["response_type"] == "audio/wav"
                    {
                        let data = reply.output["data"].as_str()
                            .filter(|_| reply.output["mimeType"] == "audio/wav")
                            .ok_or_else(|| CliError::Protocol("expected WAV reply".into()))?;
                        return Ok(json!({"content":[{"type":"audio","mimeType":"audio/wav","data":data}],"isError":false}));
                    }
                    let text = reply.output.to_string();
                    return Ok(json!({
                        "content":[{"type":"text","text":text}],
                        "isError":reply.failed
                    }));
                }
                let mut tools = Vec::new();
                for tool in tenant.tools(id)? {
                    let notice = if tool.starts_with("shared_") {
                        super::PROVIDER_NOTICE
                    } else {
                        ""
                    };
                    tools.push(json!({
                        "name":tool,
                        "description":format!("Call {tool} on pod application {id}. {notice}"),
                        "inputSchema":{"type":"object","additionalProperties":true}
                    }));
                }
                Ok(json!({"tools":tools,"_meta":{"installation":id}}))
            })?;
            Ok(exit::OK)
        })
    }
}

fn local(err: &io::Error) -> CliError {
    CliError::Local(err.to_string())
}

fn serve(
    mut input: impl BufRead,
    mut output: impl Write,
    mut call: impl FnMut(Option<&str>, Json) -> Result<Json, CliError>,
) -> Result<(), CliError> {
    let mut initialised = false;
    loop {
        let mut line = Vec::new();
        if input
            .by_ref()
            .take(MAX_LINE + 1)
            .read_until(b'\n', &mut line)
            .map_err(|e| local(&e))?
            == 0
        {
            return Ok(());
        }
        if u64::try_from(line.len()).map_or(true, |n| n > MAX_LINE) {
            return Err(CliError::Usage("oversized MCP request".into()));
        }
        let request: Json = serde_json::from_slice(&line)
            .map_err(|_| CliError::Usage("invalid MCP request".into()))?;
        let Some(id) = request.get("id") else {
            continue;
        };
        if !(id.is_number() || id.is_string()) || request["jsonrpc"] != "2.0" {
            return Err(CliError::Usage("invalid JSON-RPC request".into()));
        }
        let method = request["method"].as_str().unwrap_or_default();
        let result = match method {
            "initialize" if !initialised => {
                initialised = true;
                Ok(
                    json!({"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":"stratum-app","version":env!("CARGO_PKG_VERSION")}}),
                )
            }
            "ping" => Ok(json!({})),
            "tools/list" if initialised => {
                call(None, Json::Null).map_err(|_| (-32002, "service unavailable"))
            }
            "tools/call" if initialised => {
                let p = &request["params"];
                let args = p.get("arguments").cloned().unwrap_or_else(|| json!({}));
                match p["name"].as_str() {
                    Some(n) if stratum_node_core::valid_tool_name(n) && args.is_object() => {
                        call(Some(n), args).map_err(|_| (-32003, "dispatch failed or refused"))
                    }
                    _ => Err((-32602, "invalid tool or arguments")),
                }
            }
            _ => Err((-32601, "method not available")),
        };
        let response = match result {
            Ok(value) => json!({"jsonrpc":"2.0","id":id,"result":value}),
            Err((code, message)) => {
                json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
            }
        };
        writeln!(output, "{response}")
            .and_then(|()| output.flush())
            .map_err(|e| local(&e))?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_limits_calls_to_the_initialised_tools_protocol() {
        let input = br#"{"jsonrpc":"2.0","id":0,"method":"tools/list"}
{"jsonrpc":"2.0","id":1,"method":"initialize"}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list"}
{"jsonrpc":"2.0","id":"q","method":"tools/call","params":{"name":"echo","arguments":{"x":1}}}
{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"../bad"}}
{"jsonrpc":"2.0","id":5,"method":"app/stop"}
"#;
        let mut bytes = Vec::new();
        let mut calls = 0;
        serve(&input[..], &mut bytes, |name, args| {
            calls += 1;
            if name.is_some() {
                assert_eq!(name, Some("echo"));
                assert_eq!(args, json!({"x":1}));
            }
            Ok(json!({}))
        })
        .expect("serve");
        let replies = String::from_utf8(bytes)
            .expect("text")
            .lines()
            .map(|line| serde_json::from_str::<Json>(line).expect("json"))
            .collect::<Vec<_>>();
        assert_eq!(calls, 2);
        assert_eq!(replies.len(), 6);
        assert_eq!(replies[3]["id"], "q");
        for index in [0, 4, 5] {
            assert!(replies[index]["error"].is_object());
        }
    }
}
