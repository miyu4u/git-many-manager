use super::with_timestamp;
use chrono::NaiveDate;
use test_case::test_case;

// 고정 시각으로 타임스탬프 형식과 메시지 앞 공백을 함께 검증한다.
#[test_case("repo-42", 3, "2026-12-01 09:08:07 repo-42: 3개"; "타임스탬프 뒤에 공백 하나를 두고 보간된 메시지를 출력한다")]
fn timestamped_message(repo: &str, count: u32, expected: &str) {
    let time = NaiveDate::from_ymd_opt(2026, 12, 1)
        .unwrap()
        .and_hms_opt(9, 8, 7)
        .unwrap();
    let mut output = String::new();
    with_timestamp(time, format_args!("{repo}: {count}개"), |line| {
        output = line.to_string()
    });
    assert_eq!(output, expected);
}
