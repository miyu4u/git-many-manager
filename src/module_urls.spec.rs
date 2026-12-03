use super::*;
use test_case::test_case;

// 상대 URL 해석에서 저장소 이름을 디렉터리로 취급하는지 확인한다.
#[test_case((); "상대 URL을 해석할 때 원격 저장소 이름을 디렉토리로 취급한다")]
fn relative_url_treats_repository_basename_as_a_directory(_: ()) {
    for (base, relative, expected) in [
        (
            "https://host/org/root.git",
            "../child.git",
            "https://host/org/child.git",
        ),
        (
            "https://host/org/root.git/",
            "./child.git/",
            "https://host/org/root.git/child.git",
        ),
        (
            "git@host:org/root.git",
            "../child.git",
            "git@host:org/child.git",
        ),
        ("git@host:root.git", "../child.git", "git@host:child.git"),
        ("git@host:/root.git", "../child.git", "git@host:/child.git"),
        ("/repos/root.git", "../child.git", "/repos/child.git"),
        (
            "file://localhost/repos/root.git",
            "../child.git",
            "file://localhost/repos/child.git",
        ),
    ] {
        assert_eq!(
            resolve_relative(location(base).unwrap(), relative).unwrap(),
            expected
        );
    }
}

// 상대 URL이 원격 주소의 루트를 벗어나지 못하는지 확인한다.
#[test_case((); "원격 주소의 루트 밖으로 벗어나는 상대 URL을 거부한다")]
fn relative_url_cannot_cross_the_endpoint_root(_: ()) {
    for base in ["https://host/root.git", "git@host:root.git", "/root.git"] {
        assert!(resolve_relative(location(base).unwrap(), "../../child.git").is_err());
    }
}

// gitlink에 대응하는 선언 섹션과 URL이 각각 하나인지 확인한다.
#[test_case((); "gitlink 경로에 매칭되는 섹션과 URL이 각각 하나인지 확인한다")]
fn gitlink_path_selects_one_section_with_one_url(_: ()) {
    let manifest = b"submodule.one.url\n/one\0submodule.one.path\nchild\0submodule.one.nested.path\nother\0submodule.one.nested.url\n/other\0";
    assert_eq!(declared_url(manifest, "child"), Ok("/one"));
    for extra in [
        b"submodule.two.path\nchild\0".as_slice(),
        b"submodule.one.path\nother\0".as_slice(),
        b"submodule.one.url\n/two\0".as_slice(),
    ] {
        assert!(declared_url(&[manifest.as_slice(), extra].concat(), "child").is_err());
    }
}

// 가장 긴 재작성 접두사를 선택하고 충돌하는 동률을 거부하는지 확인한다.
#[test_case((); "가장 긴 URL 접두사를 적용하고 길이가 같은 규칙의 충돌을 거부한다")]
fn rewrite_prefers_longest_prefix_and_rejects_conflicting_ties(_: ()) {
    let short = "url.https://other/.insteadof\ngit@alias:\0";
    let long = "url.https://mirror/.insteadof\ngit@alias:org/\0";
    let url = "git@alias:org/child.git";
    assert_eq!(
        rewrite(url, &format!("{short}{long}")).unwrap(),
        "https://mirror/child.git"
    );
    assert!(
        rewrite(
            url,
            &format!("{long}url./repos/.insteadof\ngit@alias:org/\0")
        )
        .is_err()
    );
}

// 지원 범위 밖의 주소를 거부하고 오류에 입력값을 노출하지 않는지 확인한다.
#[test_case((); "허용하지 않는 원격 주소를 거부하고 오류에 입력값을 노출하지 않는다")]
fn unsafe_endpoints_fail_without_echoing_the_input(_: ()) {
    for url in [
        "https://user:secret@host/child.git",
        "ssh://user:secret@host/child.git",
        "https://host/child.git?token=secret",
        "ext::helper",
        "ssh://-option/child.git",
        "https:///child.git",
    ] {
        assert_eq!(location(url).err(), Some(BAD_URL));
    }
}
