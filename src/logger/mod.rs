mod console;
mod operations;

use std::fmt::Arguments;

pub use console::ConsoleLogger;
pub(super) use operations::OperationLogger;

/// 운영 진단과 타임스탬프 없는 CLI 결과를 분리하는 출력 인터페이스다.
pub trait Logger {
    /// 정상 작업이나 상태 전이를 기록한다.
    fn info(&self, message: Arguments<'_>);
    /// 작업 실패를 기록하고 사용자에게 진단을 표시한다.
    fn error(&self, message: Arguments<'_>);
    /// 사람이 읽는 결과나 자동화용 데이터를 그대로 출력한다.
    fn output(&self, message: Arguments<'_>);
}
