use std::path::PathBuf;
use std::time::Duration;

mod cli;
mod hermes_cli;
mod hermes_message;
mod message_config;
pub(crate) use hermes_message::generate as generate_commit_message;
pub(crate) use message_config::MessageConfig;

pub(crate) use cli::resolve;
pub use hermes_cli::HermesAgentCLI;

/// 충돌 해결 요청 또는 결과에 포함되는 파일이다.
pub struct ConflictFile {
    /// 작업 트리 루트를 기준으로 한 파일 경로다.
    pub path: PathBuf,
    /// 충돌 내용 또는 해결된 파일 내용이다.
    pub content: String,
}

/// 에이전트에 전달할 충돌 해결 요청이다.
pub struct ResolveRequest {
    /// 에이전트에 전달할 지시문이다.
    pub prompt: String,
    /// 해결할 충돌 파일 목록이다.
    pub files: Vec<ConflictFile>,
    /// 요청에 허용되는 실행 시간이다.
    pub timeout: Duration,
}

/// 에이전트가 반환한 충돌 해결 결과다.
pub struct ResolveResult {
    /// 에이전트가 반환한 파일 목록이다. 실제 작업 트리에 반영하기 전에 검증해야 한다.
    pub files: Vec<ConflictFile>,
}

/// 충돌 해결에 사용할 프롬프트를 생성한다.
pub trait PromptFactory {
    /// `kind`에 해당하는 프롬프트를 생성한다.
    fn generate(&self, kind: &str) -> String;
}

/// 충돌 해결 요청을 처리하는 에이전트의 인터페이스다.
pub trait ConflictResolver {
    /// `request`의 충돌 파일을 에이전트에 전달하고 해결 결과를 반환한다.
    ///
    /// 반환된 파일은 작업 트리에 반영하기 전에 검증해야 한다.
    ///
    /// # Errors
    ///
    /// 충돌 해결 요청을 처리하지 못하면 실패 원인을 문자열로 반환한다.
    fn resolve(&self, request: &ResolveRequest) -> Result<ResolveResult, String>;
}

/// 에이전트와 통신하는 전송 방식의 인터페이스다.
pub trait AgentTransport {
    /// 에이전트에 `request`를 전송하고 해결 결과를 반환한다.
    ///
    /// # Errors
    ///
    /// 요청 전송이나 결과 수신에 실패하면 실패 원인을 문자열로 반환한다.
    fn send(&self, request: &ResolveRequest) -> Result<ResolveResult, String>;
}
