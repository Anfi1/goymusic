use super::super::{
    check_call, lock, CatalogCall, YtOp, Reply, RpcResult, UserInfo, CANCELLED,
};
use super::transport::Endpoint;
use super::{
    account, album, artist, confirmed, discovery, home, library, playlist, playlists, search,
    session, suggestions, transport, Failure,
};
use super::{channel, public, track_info};
use crate::stream_disk::Account;
use serde_json::{json, Value};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
enum MenuState {
    #[default]
    Empty,
    Loading,
    Ready(Result<UserInfo, Failure>, Instant),
}

#[derive(Default)]
pub(crate) struct AccountMenu {
    state: Mutex<MenuState>,
    changed: Condvar,
    pages: search::Pages,
}

// Состояние ожидания не должно пережить отмену или панику загрузчика.
struct Pending<'a> {
    menu: &'a AccountMenu,
    next: MenuState,
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        *lock(&self.menu.state) = std::mem::take(&mut self.next);
        self.menu.changed.notify_all();
    }
}

impl AccountMenu {
    fn read(
        &self,
        check: impl Fn() -> Result<Duration, Failure>,
        fetch: impl FnOnce() -> Result<Reply, Failure>,
    ) -> Result<Reply, Failure> {
        // Плейлисты и профиль разделяют один запрос. Сеть не удерживает блокировку.
        let mut pending = loop {
            let remaining = check()?;
            let mut state = lock(&self.state);
            match &*state {
                MenuState::Loading => {
                    let wait = remaining.min(Duration::from_millis(100));
                    drop(
                        self.changed
                            .wait_timeout(state, wait)
                            .unwrap_or_else(|e| e.into_inner()),
                    );
                }
                MenuState::Ready(result, until) if Instant::now() < *until => {
                    let info = result.as_ref().map_err(Clone::clone)?;
                    return Ok(Reply {
                        name: Some(info.name.clone()),
                        thumb_url: info.thumb_url.clone(),
                        channel_id: info.channel_id.clone(),
                        ..Reply::default()
                    });
                }
                _ => {
                    *state = MenuState::Loading;
                    break Pending {
                        menu: self,
                        next: MenuState::Empty,
                    };
                }
            }
        };
        let response = fetch();
        pending.next = match &response {
            Ok(reply) => MenuState::Ready(
                Ok(UserInfo {
                    channel_id: reply.channel_id.clone(),
                    name: reply.name.clone().unwrap_or_default(),
                    thumb_url: reply.thumb_url.clone(),
                }),
                Instant::now() + Duration::from_secs(300),
            ),
            Err(Failure::Stop(reason))
                if !matches!(
                    reason.as_str(),
                    "rate_limited"
                        | "YouTube Music: HTTP 403"
                        | super::super::YOUTUBE_SESSION_EXPIRED
                ) =>
            {
                MenuState::Empty
            }
            Err(error) => {
                MenuState::Ready(Err(error.clone()), Instant::now() + Duration::from_secs(2))
            }
        };
        response
    }
}

fn discovery_read(
    operation: &YtOp,
    pages: &search::Pages,
    request: impl Fn(Endpoint<'_>, Value) -> Result<Value, Failure>,
    web: impl Fn(public::Page<'_>) -> Result<Value, Failure>,
) -> Option<Result<Reply, Failure>> {
    Some(match operation {
        YtOp::GetPlaylistTracks {
            playlist_id,
            limit,
            continuation,
        } => playlist::read(playlist_id, *limit, continuation.as_deref(), request),
        YtOp::TrackInfo { id, compact: true } => track_info::fetch(id, request, web),
        YtOp::ArtistSongs {
            browse_id,
            params,
            continuation,
            all_releases: false,
        } if public::uploads_id(browse_id) => channel::uploads(
            browse_id,
            continuation.as_deref().or(params.as_deref()),
            &web,
        ),
        YtOp::Album { id } => {
            album::fetch(id, |body, cursor| request(Endpoint::Browse(cursor), body))
        }
        YtOp::Artist { id, portrait_only } => {
            artist::fetch(id, *portrait_only, &web, |body| {
                request(Endpoint::Browse(None), body)
            })
        }
        YtOp::ArtistSongs {
            browse_id,
            params,
            continuation,
            all_releases,
        } => artist::items(
            browse_id,
            params.as_deref(),
            continuation.as_deref(),
            *all_releases,
            |body, cursor| request(Endpoint::Browse(cursor), body),
        ),
        YtOp::Search { query } => {
            search::all(query, |body| request(Endpoint::Search(None), body))
        }
        YtOp::SearchMore {
            query,
            offset,
            filter,
        } => pages.fetch(query, *offset, *filter, |body, cursor| {
            request(Endpoint::Search(cursor), body)
        }),
        YtOp::GetExploreReleases { page } | YtOp::GetMixedForYou { page } => {
            discovery::fetch(
                matches!(operation, YtOp::GetMixedForYou { .. }),
                page.as_ref(),
                |body, cursor| request(Endpoint::Browse(cursor), body),
            )
        }
        YtOp::Suggestions { query } => {
            suggestions::fetch(query, |body| request(Endpoint::Suggestions, body))
        }
        _ => return None,
    })
}

fn finish(result: Result<Reply, Failure>) -> Option<RpcResult> {
    match result {
        Ok(reply) => Some(Ok(reply)),
        Err(Failure::Stop(message)) => Some(Err(message)),
        Err(Failure::Format | Failure::Playlist) => None,
    }
}

fn guest_read(operation: &YtOp, call: &CatalogCall, deadline: Instant) -> Option<RpcResult> {
    let public_playlist = matches!(operation, YtOp::GetPlaylistTracks {playlist_id, ..}
        if playlist::public_id(playlist_id).is_some());
    if !public_playlist
        && !matches!(
            operation,
            YtOp::Search { .. }
                | YtOp::SearchMore { .. }
                | YtOp::Suggestions { .. }
                | YtOp::GetExploreReleases { .. }
                | YtOp::Album { .. }
                | YtOp::TrackInfo { compact: true, .. }
                | YtOp::Artist { .. }
                | YtOp::ArtistSongs { .. }
        )
        || !crate::stream_disk::enabled()
    {
        return None;
    }
    let generation = crate::stream_disk::session_generation();
    let data = super::resolve_user_data_dir().ok()?;
    // Отсутствие сессии проверяем до запроса. При ошибке входа анонимного повтора нет.
    let available = || super::guest_allowed(call, generation, &data);
    match available() {
        Ok(true) => {}
        Ok(false) => return None,
        Err(reason) => return Some(Err(reason)),
    }
    let pages = crate::stream_disk::guest_pages(generation)?;
    let check = || match available() {
        Ok(true) => Ok(()),
        Ok(false) => Err(Failure::Stop(CANCELLED.into())),
        Err(e) => Err(Failure::Stop(e)),
    };
    let result = discovery_read(
        operation,
        &pages,
        |endpoint, body| {
            check()?;
            transport::catalog(endpoint, body, None, call, deadline)
        },
        |page| {
            check()?;
            public::request(page, call, deadline)
        },
    )?;
    finish(check().and(result))
}

pub(in super::super) fn startup_read(
    operation: &YtOp,
    timeout: Duration,
    call: &CatalogCall,
) -> Option<RpcResult> {
    read(operation, timeout, call, None)
}

pub(super) fn read(
    operation: &YtOp,
    timeout: Duration,
    call: &CatalogCall,
    pager: Option<&mut playlists::Pager>,
) -> Option<RpcResult> {
    let deadline = Instant::now() + timeout;
    let Some(account) = Account::current() else {
        return guest_read(operation, call, deadline);
    };
    let request = |target: Endpoint<'_>, body: Value| {
        session::request(&account, call, |headers| {
            transport::catalog(target, body, Some(headers), call, deadline)
        })
    };
    let menu = || {
        account.menu().read(
            || {
                check_call(call).map_err(Failure::Stop)?;
                account
                    .profile()
                    .ok_or_else(|| Failure::Stop(CANCELLED.into()))?;
                deadline
                    .checked_duration_since(Instant::now())
                    .filter(|left| !left.is_zero())
                    .ok_or_else(|| Failure::Stop("YouTube Music timed out".into()))
            },
            || {
                let doc = request(Endpoint::Account, json!({}))?;
                account::parse(&doc)
            },
        )
    };
    let result = match operation {
        YtOp::GetUserInfo => menu(),
        YtOp::GetLibrary { .. }
        | YtOp::GetLibraryRaw { .. }
        | YtOp::ShuffleLibrarySongs => library::fetch_page(operation, request, pager),
        YtOp::LibraryConfirmedLikes { known_ids } => {
            confirmed::fetch(known_ids, |body, cursor| {
                request(Endpoint::Browse(cursor), body)
            })
        }
        YtOp::GetPlaylists => menu().and_then(|owner| {
            playlists::fetch(&owner, |body, cursor| {
                request(Endpoint::Browse(cursor), body)
            })
        }),
        YtOp::GetHomeSections { continuation } => {
            home::fetch(continuation.is_some(), |body| {
                request(Endpoint::Browse(continuation.as_deref()), body)
            })
        }
        _ => discovery_read(operation, &account.menu().pages, request, |page| {
            account
                .profile()
                .ok_or_else(|| Failure::Stop(CANCELLED.into()))?;
            public::request(page, call, deadline)
        })?,
    };
    if let Err(reason) = check_call(call) {
        return Some(Err(reason));
    }
    if account.profile().is_none() {
        return Some(Err(CANCELLED.into()));
    }
    finish(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn playlist_and_profile_share_one_menu_but_a_new_account_starts_empty() {
        let menu = AccountMenu::default();
        let fetches = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    let result = menu
                        .read(
                            || Ok(Duration::from_secs(1)),
                            || {
                                fetches.fetch_add(1, Ordering::SeqCst);
                                Ok(Reply {
                                    name: Some("First".into()),
                                    ..Reply::default()
                                })
                            },
                        )
                        .unwrap();
                    assert_eq!(result.name.as_deref(), Some("First"));
                });
            }
        });
        assert_eq!(fetches.load(Ordering::SeqCst), 1);
        let other = AccountMenu::default();
        assert!(matches!(
            other.read(|| Ok(Duration::from_secs(1)), || Err(Failure::Format)),
            Err(Failure::Format)
        ));
    }

    #[test]
    fn waiting_reader_does_not_depend_on_the_inflight_response_to_cancel() {
        let menu = AccountMenu::default();
        *lock(&menu.state) = MenuState::Loading;
        let waits = AtomicUsize::new(0);
        let result = menu.read(
            || {
                if waits.fetch_add(1, Ordering::SeqCst) == 0 {
                    Ok(Duration::from_millis(2))
                } else {
                    Err(Failure::Stop(CANCELLED.into()))
                }
            },
            || panic!("cancelled"),
        );
        assert!(matches!(result, Err(Failure::Stop(msg)) if msg == CANCELLED));
    }

    #[test]
    fn cancellation_allows_the_other_reader_to_retry_but_rate_limit_does_not() {
        let menu = AccountMenu::default();
        assert!(menu
            .read(
                || Ok(Duration::from_secs(1)),
                || Err(Failure::Stop(CANCELLED.into()))
            )
            .is_err());
        assert!(menu
            .read(
                || Ok(Duration::from_secs(1)),
                || Err(Failure::Stop("YouTube Music timed out".into()))
            )
            .is_err());
        let reply = menu.read(
            || Ok(Duration::from_secs(1)),
            || Err(Failure::Stop("rate_limited".into())),
        );
        assert!(matches!(reply, Err(Failure::Stop(msg)) if msg == "rate_limited"));
        assert!(
            matches!(menu.read(|| Ok(Duration::from_secs(1)), || panic!("duplicate menu")), Err(Failure::Stop(msg)) if msg == "rate_limited")
        );
    }
}
