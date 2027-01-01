use std::io::{ErrorKind, Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex, TryLockError};
use std::time::Duration;

use super::{
    id,
    transport::{Transport, EXPIRED},
    Payload, BAD_RESPONSE,
};
use serde_json::Value;

pub(super) const UNAVAILABLE: &str = "Yandex profile unavailable";
use super::super::lock;

#[derive(Default)]
struct State {
    active: Option<Arc<Session>>,
    choice: u64,
}
static CURRENT: Mutex<State> = Mutex::new(State {
    active: None,
    choice: 0,
});
static RESTORING: Mutex<()> = Mutex::new(());
const CHANGED: &str = "Yandex account changed";

pub(super) struct Session {
    pub token: String,
    pub uid: String,
    pub login: Option<String>,
}

fn read(path: &Path) -> Result<Option<String>, String> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(UNAVAILABLE.into()),
    };
    let mut text = String::new();
    file.take(65537)
        .read_to_string(&mut text)
        .map_err(|_| UNAVAILABLE)?;
    if text.len() > 65536 {
        return Err(UNAVAILABLE.into());
    }
    Ok(Some(text.trim().to_owned()))
}

fn legacy(local: &Path, electron: Option<&Path>) -> Result<String, String> {
    for root in [Some(local), electron].into_iter().flatten() {
        if let Some(text) = read(&root.join("yandex.json"))? {
            let value: Value = serde_json::from_str(&text).map_err(|_| UNAVAILABLE)?;
            return Ok(value["token"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .to_owned());
        }
    }
    Ok(String::new())
}

fn save(path: &Path, token: &str, replace: bool) -> Result<bool, String> {
    let dir = path.parent().ok_or(UNAVAILABLE)?;
    std::fs::create_dir_all(dir).map_err(|_| UNAVAILABLE)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(|_| UNAVAILABLE)?;
    temp.write_all(token.as_bytes()).map_err(|_| UNAVAILABLE)?;
    temp.as_file().sync_all().map_err(|_| UNAVAILABLE)?;
    let result = if replace {
        temp.persist(path)
    } else {
        temp.persist_noclobber(path)
    };
    match result {
        Ok(_) => Ok(true),
        Err(e) if !replace && e.error.kind() == ErrorKind::AlreadyExists => Ok(false),
        Err(_) => Err(UNAVAILABLE.into()),
    }
}

fn resolve(
    state: &Mutex<State>,
    path: &Path,
    restore: &dyn Fn() -> Result<String, String>,
    change: Option<&str>,
    validate: &dyn Fn(&str) -> Result<Value, String>,
) -> Result<Option<Arc<Session>>, String> {
    for _ in 0..2 {
        let (choice, selected) = {
            let mut slot = lock(state);
            match change {
                Some(t) => {
                    slot.choice = slot.choice.wrapping_add(1);
                    (slot.choice, Some(t.trim().to_owned()))
                }
                None => {
                    let selected = read(path)?;
                    if let Some(active) = slot
                        .active
                        .as_ref()
                        .filter(|s| Some(&s.token) == selected.as_ref())
                    {
                        return Ok(Some(active.clone()));
                    }
                    slot.active = None;
                    (slot.choice, selected)
                }
            }
        };
        let migrate = selected.is_none();
        let token = match selected {
            Some(token) => token,
            None => {
                let restored = restore()?;
                if lock(state).choice != choice {
                    return Err(CHANGED.into());
                }
                restored
            }
        };
        // Не держим состояние аккаунта во время запроса. Выход должен сработать сразу.
        let current = if token.is_empty() {
            None
        } else {
            let status = validate(&token)?;
            let account = &status["account"];
            let uid = id(&account["uid"]).ok_or(BAD_RESPONSE)?;
            let login = ["displayName", "login"]
                .iter()
                .find_map(|k| account[*k].as_str().filter(|s| !s.trim().is_empty()))
                .map(str::to_owned);
            Some(Arc::new(Session {
                token: token.clone(),
                uid,
                login,
            }))
        };
        let mut slot = lock(state);
        if slot.choice != choice {
            return Err(CHANGED.into());
        }
        // Пустой нативный файл фиксирует выход. Импорт из Electron сохраняет более свежий выбор.
        if change.is_some() {
            save(path, &token, true)?;
        } else if migrate {
            // Пока читали старый профиль, параллельный вход мог сохранить выбор.
            let conflict = if current.is_some() {
                !save(path, &token, false)?
            } else {
                read(path)?.is_some()
            };
            if conflict {
                continue;
            }
        } else if read(path)?.as_deref() != Some(&token) {
            continue;
        }
        slot.active = current.clone();
        return Ok(current);
    }
    Err(CHANGED.into())
}

pub(super) fn acquire(
    net: &Transport<'_>,
    path: &Path,
    change: Option<&str>,
) -> Result<Option<Arc<Session>>, String> {
    net.remaining()?;
    // Одновременные чтения разделяют проверку профиля. Ручная смена аккаунта от нее не зависит.
    let _guard = if change.is_none() {
        Some(loop {
            let wait = net.remaining()?;
            match RESTORING.try_lock() {
                Ok(guard) => break guard,
                Err(TryLockError::Poisoned(err)) => break err.into_inner(),
                Err(TryLockError::WouldBlock) => {
                    std::thread::sleep(wait.min(Duration::from_millis(10)))
                }
            }
        })
    } else {
        None
    };
    resolve(
        &CURRENT,
        path,
        &|| {
            legacy(
                &super::super::resolve_user_data_dir()?,
                crate::offline_start::electron_dir().as_deref(),
            )
        },
        change,
        &|token| {
            let result = net.send(token, "/account/status", &[], Payload::Get)?;
            net.remaining()?;
            Ok(result)
        },
    )
}

pub(super) fn finish(session: &Arc<Session>, path: &Path, expired: bool) -> Result<(), String> {
    let mut slot = lock(&CURRENT);
    if expired
        && slot
            .active
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(s, session))
    {
        slot.active = None;
    }
    if read(path)?.as_deref() != Some(&session.token) {
        return Err(CHANGED.into());
    }
    if expired {
        return Err(EXPIRED.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{cell::Cell, fs};
    #[test]
    fn switch_is_verified_and_logout_does_not_import_again() {
        let local = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let path = local.path().join("choice");
        let external = other.path().join("yandex.json");
        let raw = r#"{"token":"first"}"#;
        fs::write(&external, raw).unwrap();
        let calls = Cell::new(0);
        let slot = Mutex::new(State::default());
        let select = |choice: Option<&str>| {
            resolve(
                &slot,
                &path,
                &|| legacy(local.path(), Some(other.path())),
                choice,
                &|value| {
                    calls.set(calls.get() + 1);
                    let uid = match value {
                        "first" => 12,
                        "second" => 34,
                        "invalid" => return Ok(Value::Null),
                        _ => return Err(EXPIRED.into()),
                    };
                    Ok(json!({"account":{"uid":uid,"displayName":"Alias","login":"Other"}}))
                },
            )
        };
        let initial = select(None).unwrap().unwrap();
        assert_eq!(initial.login.as_deref(), Some("Alias"));
        assert_eq!(initial.uid, "12");
        assert!(Arc::ptr_eq(&initial, &select(None).unwrap().unwrap()));
        assert_eq!(calls.get(), 1);
        assert!(select(Some("invalid")).is_err());
        assert!(select(Some("rejected")).is_err());
        assert!(Arc::ptr_eq(&initial, &select(None).unwrap().unwrap()));
        assert_eq!(select(Some("second")).unwrap().unwrap().uid, "34");
        assert_eq!(select(None).unwrap().unwrap().uid, "34");
        assert!(select(Some("")).unwrap().is_none());
        assert!(select(None).unwrap().is_none());
        assert_eq!(calls.get(), 4);
        assert_eq!(fs::metadata(path).unwrap().len(), 0);
        assert!(fs::read_to_string(external).unwrap() == raw);
    }

    #[test]
    fn migration_keeps_concurrent_native_choice() {
        let local = tempfile::tempdir().unwrap();
        let path = local.path().join("choice");
        fs::write(local.path().join("yandex.json"), r#"{"token":"legacy"}"#).unwrap();
        let result = resolve(
            &Mutex::new(State::default()),
            &path,
            &|| legacy(local.path(), None),
            None,
            &|t| {
                if t == "legacy" {
                    fs::write(&path, "selected").unwrap();
                }
                let uid = if t == "selected" { 42 } else { 43 };
                Ok(json!({"account":{"uid":uid}}))
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(result.uid, "42");
    }

    #[test]
    fn cancelled_before_session_work() {
        let call = super::super::super::CatalogCall::new();
        call.cancel();
        let net = Transport {
            call: &call,
            deadline: std::time::Instant::now() + Duration::from_secs(3),
        };
        assert!(acquire(&net, std::path::Path::new("unreachable"), None).is_err());
    }

    #[test]
    fn logout_overtakes_pending_login_and_blocks_its_late_reply() {
        let local = tempfile::tempdir().unwrap();
        let path = local.path().join("choice");
        let state = Mutex::new(State::default());
        let res = resolve(&state, &path, &|| unreachable!(), Some("first"), &|_| {
            assert!(state.try_lock().is_ok());
            let logout = resolve(
                &state,
                &path,
                &|| unreachable!(),
                Some(""),
                &|_| unreachable!(),
            )?;
            assert!(logout.is_none());
            Ok(json!({"account":{"uid":123}}))
        });
        assert!(matches!(res,Err(msg) if msg==CHANGED));
        assert_eq!(fs::metadata(path).unwrap().len(), 0);
        assert!(lock(&state).active.is_none());
    }

    #[test]
    fn logout_during_restore_skips_validation_and_import() {
        let local = tempfile::tempdir().unwrap();
        let path = local.path().join("choice");
        let state = Mutex::new(State::default());
        let res = resolve(
            &state,
            &path,
            &|| {
                assert!(state.try_lock().is_ok());
                resolve(
                    &state,
                    &path,
                    &|| unreachable!(),
                    Some(""),
                    &|_| unreachable!(),
                )?;
                Ok("legacy".into())
            },
            None,
            &|_| unreachable!(),
        );
        assert!(matches!(res, Err(msg) if msg == CHANGED));
        assert_eq!(fs::metadata(path).unwrap().len(), 0);
    }

    #[test]
    fn empty_restore_preserves_login_that_finished_during_read() {
        let local = tempfile::tempdir().unwrap();
        let path = local.path().join("choice");
        let state = Mutex::new(State::default());
        let res = resolve(
            &state,
            &path,
            &|| {
                fs::write(&path, "selected").unwrap();
                Ok(String::new())
            },
            None,
            &|_| Ok(json!({"account":{"uid":17}})),
        );
        assert_eq!(res.unwrap().unwrap().uid, "17");
    }

    #[test]
    fn existing_profile_never_needs_legacy_storage() {
        let local = tempfile::tempdir().unwrap();
        let path = local.path().join("choice");
        let state = Mutex::new(State::default());
        let select = |change: Option<&str>| {
            resolve(&state, &path, &|| unreachable!(), change, &|_| {
                Ok(serde_json::json!({"account":{"uid":17}}))
            })
        };
        assert!(select(Some("fixture")).unwrap().is_some());
        assert_eq!(select(None).unwrap().unwrap().uid, "17");
        assert!(select(Some("")).unwrap().is_none());
        assert!(select(None).unwrap().is_none());
    }
}
