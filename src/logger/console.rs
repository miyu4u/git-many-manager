use std::{fmt::Arguments, process::ExitCode};

use chrono::{Local, NaiveDateTime};

use super::Logger;
use crate::config::LOG_TIMESTAMP_FORMAT;

pub struct ConsoleLogger;

impl ConsoleLogger {
    /// 도움말·버전 또는 인자 오류를 파서가 지정한 스트림에 출력하고 해당 종료 코드를 반환한다.
    pub(crate) fn cli_response(&self, response: &clap::Error) -> ExitCode {
        // Clap의 스트림·색상·줄바꿈을 보존하고, 끊긴 출력 파이프는 기존과 같이 무시한다.
        let _ = response.print();
        ExitCode::from(response.exit_code() as u8)
    }
}

/// 로컬 날짜와 시각을 메시지 앞에 붙여 `emit` 콜백에 한 번 전달한다.
fn with_timestamp(
    timestamp: NaiveDateTime,
    message: Arguments<'_>,
    emit: impl FnOnce(Arguments<'_>),
) {
    emit(format_args!(
        "{} {message}",
        timestamp.format(LOG_TIMESTAMP_FORMAT)
    ));
}

impl Logger for ConsoleLogger {
    /// 현재 로컬 시각이 붙은 작업 메시지를 표준 출력에 쓴다.
    fn info(&self, message: Arguments<'_>) {
        with_timestamp(Local::now().naive_local(), message, |line| {
            println!("{line}");
        });
    }

    /// 현재 로컬 시각이 붙은 오류 진단을 표준 오류에 쓴다.
    fn error(&self, message: Arguments<'_>) {
        with_timestamp(Local::now().naive_local(), message, |line| {
            eprintln!("{line}");
        });
    }

    /// CLI 결과를 타임스탬프 없이 표준 출력에 쓴다.
    fn output(&self, message: Arguments<'_>) {
        println!("{message}");
    }
}

#[cfg(test)]
#[path = "console.spec.rs"]
mod tests;
