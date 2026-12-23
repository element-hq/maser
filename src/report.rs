//! "Report a problem": the log sent to Element's rageshake server, as Element Web's reports are
//! (and, for now, under its app id, with the label `maser` to tell them apart).

/// Element Web's `bug_report_endpoint_url` (MASER_RAGESHAKE_URL points a test at another).
const SUBMIT: &str = "https://rageshakes.element.io/api/submit";
/// As much of each log file as is sent: its end.
const TAIL: u64 = 1 << 20;

/// A multipart/form-data body of fields (name, file name if it is a file, content).
fn multipart(boundary: &str, parts: &[(&str, Option<&str>, &[u8])]) -> Vec<u8> {
    let mut body = Vec::new();
    for (name, file, data) in parts {
        let file = file.map_or(String::new(), |f| format!("; filename=\"{f}\""));
        body.extend(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"{file}\r\n\r\n"
            )
            .bytes(),
        );
        body.extend(*data);
        body.extend(b"\r\n");
    }
    body.extend(format!("--{boundary}--\r\n").bytes());
    body
}

/// The end of a log file (nothing if there is none: a build run from a terminal logs there).
#[cfg(not(target_arch = "wasm32"))]
fn tail(name: &str) -> Vec<u8> {
    use std::io::{Read, Seek, SeekFrom};
    let mut out = Vec::new();
    if let Ok(mut f) = std::fs::File::open(crate::data_dir().join(name)) {
        let len = f.metadata().map_or(0, |m| m.len());
        let _ = f.seek(SeekFrom::Start(len.saturating_sub(TAIL)));
        let _ = f.read_to_end(&mut out);
    }
    out
}

/// Send what the user wrote and the logs. Who they are is `ids` (user id, device id).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) async fn submit(text: String, ids: Option<(String, String)>) -> Result<(), String> {
    let url = std::env::var("MASER_RAGESHAKE_URL").unwrap_or_else(|_| SUBMIT.to_owned());
    let agent = format!(
        "maser {} ({})",
        crate::update::VERSION,
        std::env::consts::OS
    );
    let (user, device) = ids.unwrap_or_default();
    let (log, old) = (tail("maser.log"), tail("maser.log.old"));
    // (No log holds this: the time is in it.)
    let boundary = format!(
        "maser-{:x}",
        web_time::SystemTime::UNIX_EPOCH
            .elapsed()
            .map_or(0, |d| d.as_nanos())
    );
    let mut parts: Vec<(&str, Option<&str>, &[u8])> = vec![
        ("text", None, text.as_bytes()),
        ("app", None, b"element-web"),
        ("label", None, b"maser"),
        ("version", None, crate::update::VERSION.as_bytes()),
        ("user_agent", None, agent.as_bytes()),
        ("user_id", None, user.as_bytes()),
        ("device_id", None, device.as_bytes()),
    ];
    for (name, log) in [("maser.old.log", &old), ("maser.log", &log)] {
        if !log.is_empty() {
            parts.push(("log", Some(name), log));
        }
    }
    let body = multipart(&boundary, &parts);
    matrix_sdk::reqwest::Client::new()
        .post(url)
        .header(
            "Content-Type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[test]
fn multipart_body() {
    let body = multipart(
        "b",
        &[("text", None, b"hi"), ("log", Some("a.log"), b"x\ny")],
    );
    assert_eq!(
        String::from_utf8(body).unwrap(),
        "--b\r\nContent-Disposition: form-data; name=\"text\"\r\n\r\nhi\r\n--b\r\nContent-Disposition: \
         form-data; name=\"log\"; filename=\"a.log\"\r\n\r\nx\ny\r\n--b--\r\n"
    );
}
