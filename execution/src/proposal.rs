//! Proposal data reported by the addressed ordinary Codex connection.
use std::io::{self, BufRead, Read, Write};
use serde_json::{json, Value};

#[derive(Clone, Debug, serde::Serialize)]
pub struct ProposalCall {
    pub attempt_id: String,
    pub thread_id: String,
    pub turn_id: String,
    pub call_id: String,
    pub goal: String,
    pub criteria: String,
}

pub const MCP_CONFIG_KEY: &str = "mcp_servers.fractal_workbench_proposals";
pub const MCP_TOOL: &str = "propose";
const MCP_SERVER: &str = "fractal_workbench_proposals";
const MCP_RECEIPT: &str = "Workbench proposal received for local review. No worker was started.";

pub fn is_mcp_receipt(item: &Value) -> bool {
    item["server"] == MCP_SERVER && item["tool"] == MCP_TOOL && item["status"] == "completed"
        && item["error"].is_null() && item["result"]["content"].as_array().is_some_and(|items|
            items.len()==1 && items[0]["type"]=="text" && items[0]["text"]==MCP_RECEIPT)
}

/// Inline stdio tool for a resumed Codex conversation. It validates the shape
/// and returns a fixed receipt. The host resolves the original thread and turn
/// from the native item/completed event, outside this process.
pub fn serve_mcp() -> io::Result<()> {
    let mut input=io::stdin().lock();
    let mut output=io::stdout().lock();
    let mut line=Vec::new();
    loop {
        line.clear();
        let size=(&mut input).take(32*1024+1).read_until(b'\n', &mut line)?;
        if size==0 {return Ok(());}
        if size>32*1024 {return Err(io::Error::new(io::ErrorKind::InvalidData,"oversize MCP request"));}
        let request:Value=serde_json::from_slice(&line).map_err(io::Error::other)?;
        let Some(id)=request.get("id") else {continue};
        let method=request["method"].as_str().unwrap_or("");
        let result=match method {
            "initialize"=>json!({"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":MCP_SERVER,"version":"1"}}),
            "ping"=>json!({}),
            "tools/list"=>{
                let mut spec=dynamic_tool();
                let fields=spec.as_object_mut().unwrap();
                fields.remove("type");
                fields.remove("deferLoading");
                spec["name"]=json!(MCP_TOOL);
                spec["annotations"]=json!({"readOnlyHint":true,"destructiveHint":false,"openWorldHint":false});
                json!({"tools":[spec]})
            }
            "tools/call"=>{
                let ok=request["params"]["name"]==MCP_TOOL && arguments(&request["params"]["arguments"]).is_some();
                json!({"isError":!ok,"content":[{"type":"text","text":if ok {MCP_RECEIPT} else {"Invalid proposal arguments."}}]})
            }
            _=>{
                writeln!(output,"{}",json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unknown method"}}))?;
                output.flush()?;
                continue;
            }
        };
        writeln!(output,"{}",json!({"jsonrpc":"2.0","id":id,"result":result}))?;
        output.flush()?;
    }
}

pub fn dynamic_tool() -> Value {
    json!({
        "type":"function",
        "deferLoading":false,
        "name":"fractal_delegate",
        "description":"Propose a bounded task for the user to issue to dsh in this Workbench project. Provide the task and observable expected result. The host shows the user the project and worker permissions. The proposal grants no permission, does not launch a worker and cannot select a recipient or path.",
        "inputSchema":{
            "type":"object","additionalProperties":false,
            "properties":{"task":{"type":"string","maxLength":4096},"expected_result":{"type":"string","maxLength":2048}},
            "required":["task","expected_result"]
        }
    })
}

pub fn arguments(raw: &Value) -> Option<(String,String)> {
    let parsed;
    let value = if let Some(text) = raw.as_str() {
        if text.len() > 32*1024 { return None; }
        parsed = serde_json::from_str::<Value>(text).ok()?;
        &parsed
    } else { raw };
    let fields = value.as_object()?;
    if fields.len() != 2 { return None; }
    let goal = fields.get("task")?.as_str()?.trim();
    let criteria = fields.get("expected_result")?.as_str()?.trim();
    if goal.is_empty() || criteria.is_empty() || goal.len() > 4096 || criteria.len() > 2048
        || goal.contains('\0') || criteria.contains('\0') { return None; }
    Some((goal.into(), criteria.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proposal_arguments_never_supply_authority_or_choose_a_receiver() {
        let proposed = json!({"task":"check", "expected_result":"report"});
        assert_eq!(arguments(&proposed),Some(("check".into(),"report".into())));
        assert_eq!(arguments(&Value::String(proposed.to_string())),arguments(&proposed));
        for field in ["authorize","grant_id","provider","cwd","project_id","session_id"] {
            let mut changed=proposed.clone();changed[field]=json!("extra");
            assert!(arguments(&changed).is_none());
        }
        assert!(arguments(&json!({"task":" ","expected_result":"output"})).is_none());
        assert!(arguments(&json!({"task":"one","expected_result":"x".repeat(2049)})).is_none());
    }
}