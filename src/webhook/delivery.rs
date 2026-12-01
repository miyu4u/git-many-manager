use std::ffi::OsString;
use std::io::Write;
use std::process::{Command, ExitStatus};

use serde::Serialize;
use tempfile::NamedTempFile;

use super::url::allowed_protocol;
use crate::config::{
    APP_NAME, DISCARD_OUTPUT, DISCORD_WEBHOOK_ENV, WEBHOOK_HTTP_TIMEOUT_SECS,
    WEBHOOK_PROCESS_TIMEOUT,
};
use crate::process;

#[derive(Serialize)]
struct Payload {
    content: String,
    allowed_mentions: AllowedMentions,
}

#[derive(Serialize)]
struct AllowedMentions {
    parse: [&'static str; 0],
}

/// 저장소 이벤트를 멘션이 금지된 Discord 메시지로 전달한다.
///
/// # Errors
/// URL 검증, 요청 실행 또는 HTTP 응답 확인에 실패하면 비밀값 없는 진단을 반환한다.
pub(crate) fn notify(url: &str, variable: &str, repo_id: &str, event: &str) -> Result<(), String> {
    let protocols = allowed_protocol(url)?;

    // The validated URL is the only config value. Neither it nor the JSON goes in argv.
    let mut config = NamedTempFile::new().map_err(|_| "cannot create webhook URL config")?;
    writeln!(config, "url = \"{url}\"").map_err(|_| "cannot write webhook URL config")?;
    let mut body = NamedTempFile::new().map_err(|_| "cannot create webhook request body")?;
    let payload = Payload {
        content: format!("{APP_NAME}: {repo_id} — {event}"),
        allowed_mentions: AllowedMentions { parse: [] },
    };
    serde_json::to_writer(&mut body, &payload).map_err(|_| "cannot write webhook request body")?;
    let mut data_arg = OsString::from("@");
    data_arg.push(body.path());

    let mut command = Command::new("curl");
    command
        .env_remove(variable)
        .env_remove(DISCORD_WEBHOOK_ENV)
        .env_remove("SSLKEYLOGFILE")
        .args([
            "--disable",
            "--silent",
            "--globoff",
            "--no-location",
            "--proto",
            protocols,
            "--noproxy",
            "*",
            "--max-time",
            WEBHOOK_HTTP_TIMEOUT_SECS,
            "--header",
            "Content-Type: application/json",
            "--output",
            DISCARD_OUTPUT,
            "--write-out",
            "%{http_code}",
            "--data-binary",
        ])
        .arg(data_arg)
        .arg("--config")
        .arg(config.path());
    let (status, output) = process::capture(&mut command, WEBHOOK_PROCESS_TIMEOUT)
        .map_err(|err| format!("webhook: {err}"))?;
    check_response(status, &output)
}

/// curl 종료와 정확히 세 자리인 HTTP 상태를 확인하고 2xx만 성공으로 처리한다.
fn check_response(status: ExitStatus, output: &[u8]) -> Result<(), String> {
    if !status.success() {
        return Err(match status.code() {
            Some(code) => format!("webhook curl exited with code {code}"),
            None => "webhook curl terminated without an exit code".to_owned(),
        });
    }
    let code = match output {
        [a @ b'1'..=b'5', b @ b'0'..=b'9', c @ b'0'..=b'9'] => {
            100 * u16::from(*a - b'0') + 10 * u16::from(*b - b'0') + u16::from(*c - b'0')
        }
        _ => return Err("webhook curl returned no valid HTTP status".to_owned()),
    };
    if !(200..300).contains(&code) {
        return Err(format!("webhook returned HTTP {code}"));
    }
    Ok(())
}

#[cfg(test)]
#[path = "delivery.spec.rs"]
mod tests;
