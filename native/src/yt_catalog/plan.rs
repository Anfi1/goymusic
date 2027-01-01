use super::super::{youtube_resource_id, youtube_video_id};

const MAX_PLAYLIST_ID_LEN: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Plan {
    pub primary: String,
    pub fallback: Option<String>,
    pub limit: usize,
}

pub(super) fn plan(video: Option<&str>, context: Option<&str>) -> Option<Plan> {
    let default = match video {
        Some(id) if youtube_video_id(id) => Some(format!("RDAMVM{id}")),
        Some(_) => return None,
        None => None,
    };
    let from_context = match context {
        Some(raw) if !raw.is_empty() => normalize_context(raw)?,
        _ => None,
    };
    match (from_context, default) {
        (Some(primary), Some(def)) if primary != def => Some(Plan {
            primary,
            fallback: Some(def),
            limit: 100,
        }),
        (Some(primary), Some(_)) | (None, Some(primary)) => Some(Plan {
            primary,
            fallback: None,
            limit: 50,
        }),
        (Some(primary), None) => Some(Plan {
            primary,
            fallback: None,
            limit: 100,
        }),
        (None, None) => None,
    }
}

// Снимаем ровно один префикс VL. Распознанные, но битые ID отклоняем.
fn normalize_context(raw: &str) -> Option<Option<String>> {
    let id = raw.strip_prefix("VL").unwrap_or(raw);
    let preserve = id.starts_with("RD") || id == "MLCT";
    let wrap = id.starts_with("PL") || id.starts_with("OLAK");
    if !preserve && !wrap {
        return Some(None);
    }
    if id.len() > MAX_PLAYLIST_ID_LEN || !youtube_resource_id(id) {
        return None;
    }
    Some(Some(if wrap {
        format!("RDAMPL{id}")
    } else {
        id.to_owned()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEED: &str = "VidSeed_01A";
    const DEF: &str = "RDAMVMVidSeed_01A";

    #[test]
    fn defaults_and_ignored_contexts() {
        let base = Plan {
            primary: DEF.into(),
            fallback: None,
            limit: 50,
        };
        for ctx in [
            None,
            Some(""),
            Some("FEmusic_history"),
            Some("search:query"),
            Some("VLVLPLsyn_1"),
            Some(DEF),
            Some("VLRDAMVMVidSeed_01A"),
        ] {
            assert_eq!(plan(Some(SEED), ctx), Some(base.clone()));
        }
        assert_eq!(plan(None, None), None);
        assert_eq!(plan(None, Some("FEmusic_history")), None);
    }

    #[test]
    fn context_mapping_and_fallback() {
        let cases = [
            ("RDsyn_mix-1", "RDsyn_mix-1"),
            ("VLRDsyn_mix-1", "RDsyn_mix-1"),
            ("MLCT", "MLCT"),
            ("VLMLCT", "MLCT"),
            ("PLsyn_list_1", "RDAMPLPLsyn_list_1"),
            ("VLPLsyn_list_1", "RDAMPLPLsyn_list_1"),
            ("OLAKsyn_alb_1", "RDAMPLOLAKsyn_alb_1"),
            ("VLOLAKsyn_alb_1", "RDAMPLOLAKsyn_alb_1"),
        ];
        for (ctx, want) in cases {
            let with_seed = Plan {
                primary: want.into(),
                fallback: Some(DEF.into()),
                limit: 100,
            };
            let no_seed = Plan {
                primary: want.into(),
                fallback: None,
                limit: 100,
            };
            assert_eq!(plan(Some(SEED), Some(ctx)), Some(with_seed));
            assert_eq!(plan(None, Some(ctx)), Some(no_seed));
        }
    }

    #[test]
    fn rejects_invalid_ids_and_overlong_playlist() {
        let max_ok = format!("RD{}", "a".repeat(254));
        let too_long = format!("RD{}", "a".repeat(255));
        let ok_plan = Plan {
            primary: max_ok.clone(),
            fallback: None,
            limit: 100,
        };
        assert_eq!(plan(None, Some(&max_ok)), Some(ok_plan));
        assert_eq!(plan(Some(SEED), Some(&too_long)), None);
        assert_eq!(plan(Some(SEED), Some("PLbad!id")), None);
        assert_eq!(plan(Some(SEED), Some("VLRDbad id")), None);
        assert_eq!(plan(Some("short_id"), None), None);
        assert_eq!(plan(Some("bad!char_11"), Some("PLsyn_1")), None);
    }
}
