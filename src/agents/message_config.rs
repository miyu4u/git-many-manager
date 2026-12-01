use serde::Deserialize;
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MessageConfig {
    pub(crate) harness: Harness,
    pub(crate) model: String,
    pub(crate) python: PathBuf,
    pub(crate) hermes_install: PathBuf,
    pub(crate) hermes_home: PathBuf,
    #[serde(default = "default_provider")]
    pub(crate) provider: String,
    #[serde(default = "default_timeout")]
    pub(crate) timeout_secs: u64,
    #[serde(default)]
    pub(crate) public_paths: BTreeMap<u64, Vec<String>>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Harness {
    Hermes,
}

const fn default_timeout() -> u64 {
    20
}

fn default_provider() -> String {
    "openai-codex".into()
}

impl MessageConfig {
    /// 커밋 메시지 전용 하네스 설정 형식을 검사한다.
    /// # Errors
    /// 실행 경로, 모델, 시간 제한 또는 공개 경로 범위가 잘못되면 필드를 반환한다.
    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        for (field, path) in [
            ("python", &self.python),
            ("hermes_install", &self.hermes_install),
            ("hermes_home", &self.hermes_home),
        ] {
            if !path.is_absolute()
                || path
                    .components()
                    .any(|p| p == std::path::Component::ParentDir)
            {
                return Err(field);
            }
        }
        if self.provider == "auto" || !token(&self.provider, 64, b"-_") {
            return Err("provider");
        }
        let (model, effort) = self.selection();
        if !token(model, 128, b"-_./")
            || effort.is_some_and(|effort| {
                !matches!(
                    effort,
                    "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
                )
            })
        {
            return Err("model");
        }
        if !(1..=120).contains(&self.timeout_secs) {
            return Err("timeout_secs");
        }
        if self.public_paths.iter().any(|(id, paths)| {
            *id == 0
                || paths.len() > 128
                || paths.iter().any(|path| !crate::git::safe_commit_path(path))
        }) {
            return Err("public_paths");
        }
        Ok(())
    }

    /// 설정 문자열을 모델 식별자와 Hermes reasoning effort로 나눈다.
    pub(crate) fn selection(&self) -> (&str, Option<&str>) {
        self.model
            .split_once(':')
            .map_or((&self.model, None), |(m, r)| (m, Some(r)))
    }
}

fn token(value: &str, max: usize, punctuation: &[u8]) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || punctuation.contains(&b))
}
