use std::{
    collections::HashSet,
    fs::{self},
    path::{Component, Path, PathBuf},
};

use crate::agents::{
    AgentTransport, ConflictFile, ConflictResolver, ResolveRequest, ResolveResult,
};

/// 임시 작업 공간에서 Hermes CLI로 충돌 해결 요청을 처리한다.
pub struct HermesAgentCLI {
    executable: PathBuf,
}

impl HermesAgentCLI {
    /// 실행할 Hermes 바이너리 경로 또는 명령 이름으로 전송기를 만든다.
    pub fn new(executable: PathBuf) -> Self {
        Self {
            executable: executable.into(),
        }
    }
    /// 상대 경로와 중복을 검사하고 요청 파일을 임시 작업 공간에 기록한다.
    fn stage_files(&self, workspace: &Path, files: &[ConflictFile]) -> Result<(), String> {
        let mut seen = HashSet::new();

        for file in files {
            // 절대 경로, 상위 디렉토리 접근, 빈 경로 거부
            if file.path.as_os_str().is_empty()
                || !file
                    .path
                    .components()
                    .all(|component| matches!(component, Component::Normal(_)))
            {
                return Err(format!("invalid file path: {}", file.path.display()));
            }

            // 동일 경로에 여러 파일이 들어오면 덮어쓰지 않고 거부
            if !seen.insert(file.path.clone()) {
                return Err(format!("duplicate file path: {}", file.path.display()));
            }

            let destination = workspace.join(&file.path);

            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent)
                    .map_err(|error| format!("could not create directory: {error}"))?;
            }

            fs::write(&destination, &file.content)
                .map_err(|error| format!("could not write file: {error}"))?;
        }
        Ok(())
    }

    /// 요청된 경로의 실행 후 파일 내용을 읽어 결과로 모은다.
    fn collect_files(
        &self,
        workspace: &Path,
        files: &[ConflictFile],
    ) -> Result<Vec<ConflictFile>, String> {
        files
            .iter()
            .map(|file| {
                let path = workspace.join(&file.path);
                let content = fs::read_to_string(&path)
                    .map_err(|error| format!("could not read file: {error}"))?;
                Ok(ConflictFile {
                    path: file.path.clone(),
                    content,
                })
            })
            .collect()
    }
}

impl ConflictResolver for HermesAgentCLI {
    /// 충돌 해결 요청을 CLI 전송 경로로 위임한다.
    fn resolve(&self, request: &ResolveRequest) -> Result<ResolveResult, String> {
        self.send(request)
    }
}

impl AgentTransport for HermesAgentCLI {
    /// 임시 작업 공간에 파일을 준비하고 Hermes 실행 후 결과를 수집한다.
    fn send(&self, request: &ResolveRequest) -> Result<ResolveResult, String> {
        let workspace = tempfile::tempdir()
            .map_err(|error| format!("could not create temporary directory: {error}"))?;

        self.stage_files(workspace.path(), &request.files)?;

        super::cli::run(
            "hermes",
            &self.executable,
            workspace.path(),
            &request.prompt,
            request.timeout,
            None,
            true,
        )?;

        let files = self.collect_files(workspace.path(), &request.files)?;

        Ok(ResolveResult { files })
    }
}

#[cfg(test)]
#[path = "hermes_cli.spec.rs"]
mod tests;
