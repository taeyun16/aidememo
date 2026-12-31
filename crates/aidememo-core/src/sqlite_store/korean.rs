//! Bounded query-side expansion for Korean engineering questions.
//! Keep the original surface tokens and pass the unmodified query to embeddings.
use std::collections::HashSet;

const SUFFIXES: &[&str] = &[
    "에서는",
    "에서도",
    "으로는",
    "으로",
    "에서",
    "까지",
    "부터",
    "에는",
    "에도",
    "인가요",
    "이란",
    "하고",
    "하면",
    "하는",
    "했다",
    "했어",
    "했나",
    "된",
    "한",
    "은",
    "는",
    "이",
    "가",
    "을",
    "를",
    "과",
    "와",
    "에",
    "의",
    "로",
    "도",
];

fn aliases(term: &str) -> &'static str {
    match term {
        "배포" => "deploy deployment",
        "빌드" => "build",
        "테스트" => "test tests",
        "검증" => "verify verification",
        "변조" => "tamper tampered",
        "무결성" => "integrity",
        "결과물" | "산출물" => "artifact artifacts",
        "파이프라인" => "pipeline",
        "클러스터" => "cluster",
        "스냅샷" => "snapshot",
        "백업" => "backup",
        "복구" | "복원" => "restore recovery",
        "저장소" => "repository storage",
        "캐시" => "cache",
        "메모리" => "memory",
        "검색" => "search retrieval",
        "색인" | "인덱스" => "index",
        "인증" => "authentication auth",
        "권한" => "permissions authorization",
        "토큰" => "token",
        "서버" => "server",
        "클라이언트" => "client",
        "호스트" => "host",
        "로컬" => "local",
        "원격" => "remote",
        "병렬" => "parallel",
        "동기화" => "sync",
        "접속" | "연결" => "connection",
        "지연" => "latency",
        "재시도" => "retry retries",
        "오류" | "에러" => "error",
        "수집" => "collect collection",
        "설정" => "config configuration",
        "서비스" => "service services",
        "세션" => "session",
        "데이터베이스" => "database",
        "마이그레이션" => "migration",
        "쿼리" => "query",
        "큐" => "queue",
        "배치" => "batch",
        "빌더" => "builder",
        "컨테이너" => "container",
        "커밋" => "commit",
        "브랜치" => "branch",
        _ => "",
    }
}

pub(super) fn expand(terms: &mut Vec<&str>) {
    if !terms
        .iter()
        .any(|t| t.chars().any(|c| ('가'..='힣').contains(&c)))
    {
        return;
    }
    let original = terms.len();
    let mut seen: HashSet<_> = terms.iter().map(|t| t.to_ascii_lowercase()).collect();
    for i in 0..original {
        let word = terms[i];
        let stem = stem(word);
        for term in std::iter::once(stem).chain(aliases(stem).split_ascii_whitespace()) {
            if seen.insert(term.to_ascii_lowercase()) {
                terms.push(term);
                if terms.len() - original == 16 {
                    return;
                }
            }
        }
    }
}

fn stem(word: &str) -> &str {
    // Don't peel a final syllable off a known noun (e.g. 메모리, 데이터베이스).
    if aliases(word).is_empty() {
        SUFFIXES
            .iter()
            .find_map(|s| {
                word.strip_suffix(s).filter(|stem| {
                    !aliases(stem).is_empty()
                        || (stem.len() >= 2
                            && stem.is_ascii()
                            && stem.chars().any(|c| c.is_ascii_alphabetic()))
                })
            })
            .unwrap_or(word)
    } else {
        word
    }
}

// Require two distinct concepts, not two synonyms for a single word.
#[cfg(feature = "semantic")]
pub(crate) fn strong_match(query: &str, content: &str) -> bool {
    let concepts: HashSet<_> = query
        .split(|c: char| !c.is_alphanumeric())
        .map(|t| aliases(stem(t)))
        .filter(|s| !s.is_empty())
        .collect();
    if concepts.len() < 2 {
        return false;
    }
    let words: HashSet<_> = content
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty() && s.is_ascii())
        .map(str::to_ascii_lowercase)
        .collect();
    concepts
        .iter()
        .filter(|set| set.split_ascii_whitespace().any(|s| words.contains(s)))
        .nth(1)
        .is_some()
}

#[cfg(all(test, feature = "semantic"))]
mod tests {
    use super::*;

    #[test]
    fn require_independent_matches_and_bound_query_growth() {
        assert!(strong_match("백업을 복구하는 과정", "Restore the BACKUP"));
        assert!(!strong_match("복구 복구하는", "restore recovery"));
        assert!(!strong_match("복구와 백업", "restore backups"));
        let mut words = vec![
            "배포",
            "테스트",
            "검증",
            "백업",
            "복구",
            "설정",
            "오류",
            "결과물",
            "서버",
            "세션",
            "호스트",
            "빌드",
            "마이그레이션",
            "컨테이너",
        ];
        let len = words.len();
        expand(&mut words);
        assert_eq!(words.len(), len + 16);
    }
}
