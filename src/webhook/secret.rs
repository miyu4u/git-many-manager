use std::{env, fs, io, path::Path};

use crate::config::{DISCORD_WEBHOOK_ENV, WEBHOOK_ENV_FILE};

/// 사용할 Discord 웹훅 변수 이름을 반환한다. 미지정 시 공용 이름을 사용한다.
pub(crate) fn variable_name(override_name: Option<&str>) -> &str {
    override_name.unwrap_or(DISCORD_WEBHOOK_ENV)
}

/// 프로세스 환경을 우선하고, 없으면 상태 디렉터리의 `.env`를 읽는다.
///
/// # Errors
/// 환경값을 해석할 수 없거나 파일 읽기 또는 해당 할당값의 구문이 실패하면 오류다.
/// 명시적으로 선택된 변수가 없을 때도 오류다. 진단에 비밀값은 포함하지 않는다.
pub(crate) fn secret(root: &Path, override_name: Option<&str>) -> Result<Option<String>, String> {
    let key = variable_name(override_name);
    match env::var(key) {
        Ok(value) => return Ok(Some(value)),
        Err(env::VarError::NotUnicode(_)) => return Err("invalid webhook environment value".into()),
        Err(env::VarError::NotPresent) => (),
    }
    let file = match fs::read_to_string(root.join(WEBHOOK_ENV_FILE)) {
        Ok(file) => Some(file),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(_) => return Err("cannot read webhook .env".into()),
    };
    let raw = file.as_deref().and_then(|text| {
        text.lines().rev().find_map(|line| {
            let (name, value) = line.split_once('=')?;
            (name.trim() == key).then(|| value.trim())
        })
    });
    match raw {
        Some(raw) => match raw.as_bytes().first() {
            Some(quote @ (b'\'' | b'"'))
                if raw.len() > 1 && raw.as_bytes().last() == Some(quote) =>
            {
                Ok(Some(raw[1..raw.len() - 1].into()))
            }
            Some(b'\'' | b'"') => Err("invalid webhook .env assignment".into()),
            _ => Ok(Some(raw.into())),
        },
        None if override_name.is_some() => {
            Err("webhook URL is missing from the environment and .env".into())
        }
        None => Ok(None),
    }
}
