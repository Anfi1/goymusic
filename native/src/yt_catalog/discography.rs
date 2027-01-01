use super::super::{Reply, Row};
use super::{artist, shelf, Failure};
use serde_json::{json, Map, Value};
use std::collections::HashSet;

#[derive(Clone, Copy)]
struct ReleasePage<'a> {
    items: &'a [Value],
    target: Option<&'a str>,
    legacy_token: Option<&'a str>,
}

impl ReleasePage<'_> {
    fn continuation(&self) -> Result<Option<(String, bool)>, Failure> {
        let mut token = None;
        for marker in self
            .items
            .iter()
            .filter_map(|item| item.get("continuationItemRenderer"))
        {
            if token.is_some() {
                return Err(Failure::Format);
            }
            token = Some(
                shelf::parse_inline_cursor(marker.as_object().ok_or(Failure::Format)?)
                    .map_err(|_| Failure::Format)?,
            );
        }
        match (token, self.legacy_token) {
            (Some(a), Some(b)) if a != b => Err(Failure::Format),
            (Some(t), _) => Ok(Some((t.to_owned(), false))),
            (_, t) => Ok(t.map(|s| (s.to_owned(), true))),
        }
    }
}

fn target_id(obj: &Map<String, Value>) -> Option<&str> {
    obj.get("targetId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

fn renderer_page<'a>(
    renderer: &'a Map<String, Value>,
    fields: &[&str],
) -> Result<ReleasePage<'a>, Failure> {
    for &field in fields {
        if let Some(items) = renderer.get(field).and_then(Value::as_array) {
            let token = shelf::parse_legacy_cursor(renderer).map_err(|_| Failure::Format)?;
            return Ok(ReleasePage {
                items,
                target: target_id(renderer),
                legacy_token: token,
            });
        }
    }
    Err(Failure::Format)
}

fn section_pages(sections: &Value) -> Result<Vec<ReleasePage<'_>>, Failure> {
    let list = sections.as_object().ok_or(Failure::Format)?;
    let page = renderer_page(list, &["contents"])?;
    let mut out = Vec::new();
    expand(page, 0, true, &mut out)?;
    if out.is_empty() {
        return Err(Failure::Format);
    }
    Ok(out)
}

fn release_data(item: &Value) -> Option<&Value> {
    item.get("musicTwoRowItemRenderer")
        .or_else(|| item.get("musicTwoColumnItemRenderer"))
        .or_else(|| item.get("musicResponsiveListItemRenderer"))
}

fn expand<'a>(
    page: ReleasePage<'a>,
    depth: usize,
    section: bool,
    out: &mut Vec<ReleasePage<'a>>,
) -> Result<(), Failure> {
    if depth > 12 {
        return Err(Failure::Format);
    }
    // Ответ на продолжение может смешивать карточки с целыми секциями.
    // Курсор секции принадлежит ей, а не последней вложенной сетке.
    let mut outer_cursor = None;
    let mut first = 0;
    for (index, item) in page.items.iter().enumerate() {
        if release_data(item).is_some() {
            continue;
        }
        if first < index {
            out.push(ReleasePage {
                items: &page.items[first..index],
                target: page.target,
                legacy_token: None,
            });
        }
        first = index + 1;
        if item.get("continuationItemRenderer").is_some() {
            if outer_cursor.replace(std::slice::from_ref(item)).is_some() {
                return Err(Failure::Format);
            }
        } else if let Some(children) = item.get("itemSectionRenderer") {
            let mut nested =
                renderer_page(children.as_object().ok_or(Failure::Format)?, &["contents"])?;
            nested.target = nested.target.or(page.target);
            expand(nested, depth + 1, true, out)?;
        } else if let Some(data) = item
            .get("gridRenderer")
            .or_else(|| item.get("musicCarouselShelfRenderer"))
            .or_else(|| item.get("musicShelfRenderer"))
        {
            let grid = renderer_page(
                data.as_object().ok_or(Failure::Format)?,
                &["items", "contents"],
            )?;
            out.push(grid);
        } else if !section
            && ![
                "musicDescriptionShelfRenderer",
                "musicHeaderRenderer",
                "messageRenderer",
                "musicNoContentRenderer",
            ]
            .iter()
            .any(|name| item.get(*name).is_some())
        {
            return Err(Failure::Format);
        }
    }
    if first < page.items.len() {
        out.push(ReleasePage {
            items: &page.items[first..],
            target: page.target,
            legacy_token: None,
        });
    }
    if outer_cursor.is_some() || page.legacy_token.is_some() {
        out.push(ReleasePage {
            items: outer_cursor.unwrap_or_default(),
            ..page
        });
    }
    Ok(())
}

fn continued_page<'a>(
    root: &'a Map<String, Value>,
    target: Option<&'a str>,
) -> Result<Vec<ReleasePage<'a>>, Failure> {
    if let Some(cont) = root.get("continuationContents") {
        if let Some(section) = cont.get("sectionListContinuation") {
            if super::shelf::is_empty_terminal_continuation(section, "contents") {
                return Ok(Vec::new());
            }
            let page = renderer_page(section.as_object().ok_or(Failure::Format)?, &["contents"])?;
            let mut out = Vec::new();
            expand(page, 0, false, &mut out)?;
            return Ok(out);
        }
        if let Some(grid_val) = cont
            .get("gridContinuation")
            .or_else(|| cont.get("musicShelfContinuation"))
        {
            if super::shelf::is_empty_terminal_continuation(grid_val, "items") {
                return Ok(Vec::new());
            }
            let grid = grid_val.as_object().ok_or(Failure::Format)?;
            return Ok(vec![renderer_page(grid, &["items", "contents"])?]);
        }
    }
    let mut exact = None;
    let mut fallback = None;
    let mut ambiguous_fallback = false;
    for key in [
        "onResponseReceivedActions",
        "onResponseReceivedEndpoints",
        "onResponseReceivedCommands",
    ] {
        let Some(actions) = root.get(key).and_then(Value::as_array) else {
            continue;
        };
        for action in actions {
            for cmd in [
                "appendContinuationItemsAction",
                "reloadContinuationItemsCommand",
            ] {
                let Some(data) = action.get(cmd).and_then(Value::as_object) else {
                    continue;
                };
                if data
                    .get("slot")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.ends_with("_HEADER"))
                    || !data.get("continuationItems").is_some_and(Value::is_array)
                {
                    continue;
                }
                let id = target_id(data);
                if target.is_some() && id == target {
                    if exact.replace(data).is_some() {
                        return Err(Failure::Format);
                    }
                } else if (target.is_none() || id.is_none()) && fallback.replace(data).is_some() {
                    ambiguous_fallback = true;
                }
            }
        }
    }
    let data = exact
        .or_else(|| fallback.filter(|_| !ambiguous_fallback))
        .ok_or(Failure::Format)?;
    let mut page = renderer_page(data, &["continuationItems"])?;
    page.target = page.target.or(target);
    let mut out = Vec::new();
    expand(page, 0, false, &mut out)?;
    Ok(out)
}

fn collect_releases(
    page: &ReleasePage<'_>,
    seen_ids: &mut HashSet<String>,
    rows: &mut Vec<Row>,
) -> Result<(), Failure> {
    for item in page.items {
        if item.get("continuationItemRenderer").is_some() {
            continue;
        }
        let data = release_data(item).ok_or(Failure::Format)?;
        let row = artist::release(data).ok_or(Failure::Format)?;
        if seen_ids.insert(row.id.clone().ok_or(Failure::Format)?) {
            rows.push(row);
        }
    }
    Ok(())
}

pub(super) fn fetch(
    id: &str,
    params: Option<&str>,
    mut browse: impl FnMut(Value, Option<&str>) -> Result<Value, Failure>,
) -> Result<Reply, Failure> {
    let body = match params {
        Some(p) => json!({ "browseId": id, "params": p }),
        None => json!({ "browseId": id }),
    };
    let mut seen_tokens = HashSet::new();
    let mut seen_ids = HashSet::new();
    let mut rows = Vec::new();
    let mut pending = std::collections::VecDeque::new();
    let mut next = Some((body.clone(), None::<String>, None::<String>));
    while let Some((request, legacy, target)) = next.take() {
        let response = browse(request, legacy.as_deref())?;
        let pages = if seen_tokens.is_empty() {
            section_pages(artist::section_list(&response)?)?
        } else {
            continued_page(
                response.as_object().ok_or(Failure::Format)?,
                target.as_deref(),
            )?
        };
        for page in pages {
            collect_releases(&page, &mut seen_ids, &mut rows)?;
            if let Some((token, legacy)) = page.continuation()? {
                if seen_tokens.len() >= 256 || !seen_tokens.insert(token.clone()) {
                    return Err(Failure::Stop(
                        "Invalid artist discography continuation".into(),
                    ));
                }
                let target = page.target.map(str::to_owned);
                let (payload, query) = if legacy {
                    (body.clone(), Some(token))
                } else {
                    (json!({"continuation":token}), None)
                };
                pending.push_back((payload, query, target));
            }
        }
        next = pending.pop_front();
    }
    Ok(Reply {
        status: Some("ok".into()),
        tracks: Some(rows),
        ..Reply::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_final_section_and_bad_sibling_do_not_drop_earlier_releases() {
        let doc = json!({"continuationContents":{"sectionListContinuation":{"contents":[]}}});
        assert!(continued_page(doc.as_object().unwrap(), None)
            .unwrap()
            .is_empty());
        let doc = json!({"onResponseReceivedCommands":[
            {"appendContinuationItemsAction":{"targetId":"catalog","continuationItems":null}},
            {"appendContinuationItemsAction":{"targetId":"catalog","continuationItems":[]}}
        ]});
        assert!(continued_page(doc.as_object().unwrap(), Some("catalog"))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn conflicting_commands_and_excess_nesting_are_rejected() {
        for target in [Some("catalog"), None] {
            let cmd = json!({"appendContinuationItemsAction":{"targetId":"catalog","continuationItems":[]}});
            let doc = json!({"onResponseReceivedActions":[cmd,cmd]});
            assert!(matches!(
                continued_page(doc.as_object().unwrap(), target),
                Err(Failure::Format)
            ));
        }
        let mut item = json!({"gridRenderer":{"items":[]}});
        for _ in 0..14 {
            item = json!({"itemSectionRenderer":{"contents":[item]}});
        }
        assert!(matches!(
            section_pages(&json!({"contents":[item]})),
            Err(Failure::Format)
        ));
    }
}
