//! Query spelling is presentation data, never a second source of request
//! values. Validate each hint before using it and never splice a resolved
//! variable into the URL without encoding it.
use super::*;

fn append_component(
    out: &mut String,
    field: &str,
    text: &str,
    format: &Value,
    vars: &serde_json::Map<String, Value>,
) {
    if let Some(raw) = format[field].as_str() {
        if !text.contains("{{")
            && !raw.contains(['&', '#'])
            && !(field == "key" && raw.contains('='))
            && !raw.chars().any(|c| c.is_control() || c.is_whitespace())
            && percent_decode(raw) == text
        {
            out.push_str(raw);
            return;
        }
    }
    // Same application/x-www-form-urlencoded alphabet as reqwest.query().
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for b in substitute_cow(text, vars).bytes() {
        if b.is_ascii_alphanumeric() || b"*-._".contains(&b) {
            out.push(b as char);
        } else if b == b' ' {
            out.push('+');
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 15) as usize] as char);
        }
    }
}

pub(super) fn target(
    base: &str,
    rows: &Value,
    vars: &serde_json::Map<String, Value>,
) -> Result<reqwest::Url, String> {
    let mut url = reqwest::Url::parse(base).map_err(|_| "Invalid request URL".to_owned())?;
    let mut query = url.query().unwrap_or_default().to_owned();
    let mut appended = false;
    for row in rows.as_array().into_iter().flatten() {
        let Some(key) = row["key"].as_str() else {
            continue;
        };
        let format = &row["query_format"];
        if row["enabled"] == false || (key.is_empty() && !format.is_object()) {
            continue;
        }
        if appended || (!query.is_empty() && !query.ends_with('&')) {
            query.push('&');
        }
        appended = true;
        append_component(&mut query, "key", key, format, vars);
        let value = row["value"].as_str().unwrap_or_default();
        if format["bare"] != true || !value.is_empty() {
            query.push('=');
            append_component(&mut query, "value", value, format, vars);
        }
    }
    if appended {
        url.set_query(Some(&query));
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hints_cannot_change_values_or_inject_delimiters() {
        let vars = serde_json::Map::from_iter([("v".into(), json!("a#b & c"))]);
        let rows = json!([
            {"key":"a=b","value":"c&d","query_format":{"key":"a=b","value":"c&d"}},
            {"key":"p","value":"{{v}}","query_format":{"value":"a#b & c","bare":true}},
            {"key":"q","value":"new","query_format":{"value":"old"}},
            {"key":"","value":"ignored"},
            {"key":"disabled","enabled":false,"query_format":{"bare":true}}
        ]);
        let url = target("https://x.test/?before=1#frag", &rows, &vars).unwrap();
        assert_eq!(
            url.as_str(),
            "https://x.test/?before=1&a%3Db=c%26d&p=a%23b+%26+c&q=new#frag"
        );
        let masked = api_secrets::mask_kv_rows(
            &json!([{"key":"token","value":"abc","query_format":{"value":"%61bc"}}]),
        );
        assert_eq!(masked, json!([{"key":"token","value":"***"}]));
    }

    #[tokio::test]
    async fn curl_query_survives_edit_persistence_and_http_on_the_wire() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(socket);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            let mut rest = String::new();
            while reader.read_line(&mut rest).await.unwrap() > 2 {
                rest.clear();
            }
            reader
                .get_mut()
                .write_all(b"HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
            line
        });
        let mut parsed = crate::rest::parse_curl(&format!(
            "curl 'http://{address}/a?flag&=empty&x=&=&&q=%e2%82%ac%ZZ++%FF%25&p=1#tab'"
        ))
        .unwrap();
        assert_eq!(parsed.query[5]["value"], "€%ZZ  %FF%");
        parsed.query[6]["value"] = json!("2");
        let request: ExecuteApiReq = serde_json::from_value(json!({
            "method":"GET", "url":parsed.url, "query":parsed.query
        }))
        .unwrap();
        let (builder, _, _) = prepare_request_with(
            &"query-wire-test".to_owned(),
            &request,
            &serde_json::Map::new(),
            None,
            true,
            true,
            false,
        )
        .await
        .unwrap();
        assert_eq!(builder.send().await.unwrap().status(), 503);
        assert_eq!(
            server.await.unwrap(),
            "GET /a?flag&=empty&x=&=&&q=%e2%82%ac%ZZ++%FF%25&p=2 HTTP/1.1\r\n"
        );
    }
}
