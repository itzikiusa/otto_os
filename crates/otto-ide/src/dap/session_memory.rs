//! The Memory and Disassembly views: DAP `readMemory` and `disassemble`
//! for an adapter that advertises them (lldb-dap, CodeLLDB).

use otto_core::{Error, Result};
use serde_json::{json, Value};

use super::session::DapManager;
use crate::types::{
    IdeDebugDisassembleReq, IdeDebugDisassembleResp, IdeDebugReadMemoryReq, IdeDebugReadMemoryResp,
    IdeDisassembledInstruction,
};

/// One read is at most a few screens of a hex dump.
const MAX_READ: u32 = 4096;
const MAX_INSTRUCTIONS: u32 = 400;

impl DapManager {
    pub async fn read_memory(
        &self,
        id: &str,
        req: IdeDebugReadMemoryReq,
    ) -> Result<IdeDebugReadMemoryResp> {
        let entry = self.get_entry(id)?;
        if !entry.read_snapshot().supports_read_memory {
            return Err(Error::Invalid("this debugger cannot read memory".into()));
        }
        let count = req.count.clamp(1, MAX_READ);
        let resp = entry
            .active_conn()?
            .wire
            .request(
                "readMemory",
                Some(json!({
                    "memoryReference": req.memory_reference.trim(),
                    "offset": req.offset,
                    "count": count,
                })),
            )
            .await?;
        let body = resp.body.unwrap_or_default();
        Ok(IdeDebugReadMemoryResp {
            address: body
                .get("address")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            data: body
                .get("data")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            unreadable_bytes: body
                .get("unreadableBytes")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        })
    }

    pub async fn disassemble(
        &self,
        id: &str,
        req: IdeDebugDisassembleReq,
    ) -> Result<IdeDebugDisassembleResp> {
        let entry = self.get_entry(id)?;
        if !entry.read_snapshot().supports_disassemble {
            return Err(Error::Invalid("this debugger cannot disassemble".into()));
        }
        let resp = entry
            .active_conn()?
            .wire
            .request(
                "disassemble",
                Some(json!({
                    "memoryReference": req.memory_reference.trim(),
                    "instructionOffset": req.instruction_offset,
                    "instructionCount": req.instruction_count.clamp(1, MAX_INSTRUCTIONS),
                    "resolveSymbols": true,
                })),
            )
            .await?;
        let body = resp.body.unwrap_or_default();
        let str_of = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
        let instructions = body
            .get("instructions")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|i| {
                        Some(IdeDisassembledInstruction {
                            address: str_of(i, "address")?,
                            instruction_bytes: str_of(i, "instructionBytes"),
                            instruction: str_of(i, "instruction").unwrap_or_default(),
                            symbol: str_of(i, "symbol").filter(|s| !s.is_empty()),
                            path: i
                                .get("location")
                                .and_then(|l| str_of(l, "path"))
                                .filter(|p| !p.is_empty()),
                            line: i.get("line").and_then(Value::as_u64).map(|n| n as u32),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(IdeDebugDisassembleResp { instructions })
    }
}
