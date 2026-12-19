//! Real bundled UI and WebKit IPC. The daemon owns only scripted provider
//! processes. A DOM assertion on the answer catches lost prompt delivery,
//! daemon WebSocket failures and clicks routed into the wrong split.
use super::{evaluate, wait, Webview};
use serde_json::{json, Value};

fn menu_item(view: &Webview, layer: &str, label: &str) {
    let item = format!(
        "Array.from(document.querySelectorAll('.{layer} [role=menuitem]')).find(n=>n.textContent.trim()==={})",
        json!(label)
    );
    wait(view, &format!("!!{item}"));
    evaluate(view, &format!("{item}.click();true"));
}

pub fn verify(view: &Webview, threads: &Value) {
    let rows = threads.as_array().expect("isolated runtime threads");
    assert!(!rows.is_empty());
    for row in rows {
        let provider = row["provider"].as_str().unwrap();
        let id = row["id"].as_str().unwrap();
        let transport = match provider {
            "claude" => "Stream JSON",
            "codex" => "Codex app-server",
            "pi" => "Pi RPC",
            "agy" | "gemini" | "grok" | "opencode" | "muse" => "ACP",
            _ => panic!("unrecognized fixture {provider}"),
        };
        let message = json!(format!("Native {provider} round trip ✓"));
        let route = json!(format!("#/threads/{id}"));
        let root = format!(
            "document.querySelector({})",
            json!(format!("[data-testid=runtime-thread-{id}]"))
        );
        evaluate(view, &format!("location.hash={route};true"));
        let composer = format!("{root}?.querySelector('[data-testid=runtime-composer]:enabled')");
        wait(view, &format!("!!{composer}"));
        evaluate(view, &format!("(()=>{{const field={composer};field.value={message};field.dispatchEvent(new Event('input',{{bubbles:true}}));return true}})()"));
        let send = format!("{root}?.querySelector('[data-testid=runtime-send]:enabled')");
        wait(view, &format!("!!{send}"));
        evaluate(view, &format!("{send}.click();true"));
        wait(view, &format!("Array.from({root}.querySelectorAll('.rt-assistant')).some(n=>n.textContent.includes({message}))"));
        assert_eq!(
            evaluate(
                view,
                &format!("!!{root}.querySelector('[data-testid=runtime-failed]')")
            ),
            false
        );

        let menu = "document.querySelector('[data-testid=threads-thread-menu]')";
        wait(view, &format!("!!{menu}"));
        evaluate(view, &format!("{menu}.click();true"));
        menu_item(view, "ctx-menu", "View");
        menu_item(view, "ctx-submenu", "Agent setup…");
        let setup = "document.querySelector('[data-testid=agent-setup]')";
        wait(view, &format!("!!{setup}"));
        let matches = format!(
            "{setup}.textContent.includes({}) && {setup}.textContent.includes('Supervised')",
            json!(transport)
        );
        assert_eq!(evaluate(view, &matches), true, "{provider} setup");
        wait(view, "document.querySelector('[data-testid=agent-setup-input]')?.textContent.includes('Subagent instructions') === true");
        evaluate(
            view,
            &format!(
                "{setup}.closest('[role=dialog]').querySelector('button.primary').click();true"
            ),
        );
        wait(view, &format!("!{setup}"));
        println!(
            "PASS native thread {provider} ({transport}), prompt, answer and supervised setup"
        );
    }
}
