//! Exercise desktop plugin startup without reading the child document or
//! retaining any initialization payload. The fixture daemon is disposable.
use super::{evaluate, wait, Webview};
use serde_json::json;

pub fn verify(view: &Webview, base: &str) {
    for (slug, signal) in [
        ("team-performance", "otto:ready"),
        ("legacy-probe", "fixture:legacy-mounted"),
    ] {
        let selector = json!(format!("iframe[data-plugin='{slug}']"));
        let listen = format!(
            r#"(()=>{{
                window.probeMounted = false;
                window.addEventListener('message', function mounted(e){{
                    if (e.origin !== {} || e.source !== document.querySelector({selector})?.contentWindow ||
                        e.data?.type !== {} || Object.keys(e.data).length !== 1) return;
                    window.probeMounted = true;
                    window.removeEventListener('message', mounted);
                }});
                location.hash = '#/plugin/{slug}';
                return true;
            }})()"#,
            json!(base),
            json!(signal)
        );
        evaluate(view, &listen);
        wait(view, "window.probeMounted");
        wait(
            view,
            &format!(
                "document.querySelector({selector})?.offsetWidth > 0 && !document.querySelector('.plugin-page .pf-loading')"
            ),
        );
        println!("PASS native plugin {slug}, cross-origin init and visible page");
    }
}
