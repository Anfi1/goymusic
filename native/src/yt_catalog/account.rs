use serde_json::Value;

use super::super::{youtube_channel_id, Reply};
use super::Failure;

fn channel_id(menu: &Value) -> Option<&str> {
    let link = menu["sections"]
        .as_array()?
        .iter()
        .filter_map(|section| section["multiPageMenuSectionRenderer"]["items"].as_array())
        .flatten()
        .map(|item| &item["compactLinkRenderer"])
        .find(|link| link["icon"]["iconType"] == "ACCOUNT_BOX")?;
    link["navigationEndpoint"]["browseEndpoint"]["browseId"]
        .as_str()
        .filter(|id| youtube_channel_id(id))
}

pub(super) fn parse(value: &Value) -> Result<Reply, Failure> {
    if value["responseContext"]["mainAppWebResponseContext"]["loggedOut"] == true {
        return Err(Failure::Stop(super::super::YOUTUBE_SESSION_EXPIRED.into()));
    }
    let menu = &value["actions"][0]["openPopupAction"]["popup"]["multiPageMenuRenderer"];
    let header = &menu["header"]["activeAccountHeaderRenderer"];
    let name = header["accountName"]["runs"][0]["text"]
        .as_str()
        .ok_or(Failure::Format)?;
    let photo = header["accountPhoto"]["thumbnails"][0]["url"]
        .as_str()
        .ok_or(Failure::Format)?;
    Ok(Reply {
        status: Some("ok".into()),
        name: Some(if name.is_empty() { "Account" } else { name }.to_owned()),
        thumb_url: Some(photo.to_owned()),
        channel_id: channel_id(menu).map(str::to_owned),
        ..Reply::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CHANNEL: &str = "UC0123456789abcdefghijkl";

    fn account_link(icon: &str, id: &str) -> Value {
        json!({"compactLinkRenderer":{
            "icon":{"iconType":icon},
            "navigationEndpoint":{"browseEndpoint":{"browseId":id}}
        }})
    }

    fn fixture(name: &str, sections: Value) -> Value {
        json!({"actions":[{"openPopupAction":{"popup":{"multiPageMenuRenderer":{
            "header":{"activeAccountHeaderRenderer":{
                "accountName":{"runs":[{"text":name},{"text":"Unused second run"}]},
                "accountPhoto":{"thumbnails":[{"url":"https://example.invalid/first"},
                    {"url":"https://example.invalid/second"}]}
            }},
            "sections":sections
        }}}}]})
    }

    #[test]
    fn reads_primary_name_photo_and_account_box_channel() {
        let value = fixture(
            "Fixture Account",
            json!([
                {"multiPageMenuSectionRenderer":{"items":[
                    account_link("SETTINGS", "UC1111111111111111111111")
                ]}},
                {"multiPageMenuSectionRenderer":{"items":[
                    account_link("ACCOUNT_BOX", CHANNEL),
                    account_link("ACCOUNT_BOX", "UC2222222222222222222222")
                ]}}
            ]),
        );
        let reply = parse(&value).unwrap();
        assert_eq!(reply.status.as_deref(), Some("ok"));
        assert_eq!(reply.name.as_deref(), Some("Fixture Account"));
        assert_eq!(
            reply.thumb_url.as_deref(),
            Some("https://example.invalid/first")
        );
        assert_eq!(reply.channel_id.as_deref(), Some(CHANNEL));
    }

    #[test]
    fn missing_or_invalid_channel_preserves_account_metadata() {
        for sections in [
            Value::Null,
            json!([{"multiPageMenuSectionRenderer":{"items":[account_link("ACCOUNT_BOX", "../unsafe")]}}]),
        ] {
            let reply = parse(&fixture("", sections)).unwrap();
            assert_eq!(reply.name.as_deref(), Some("Account"));
            assert!(reply.channel_id.is_none());
            assert!(reply.thumb_url.is_some());
        }
    }

    #[test]
    fn distinguishes_wrong_shape_from_signed_out_response() {
        assert!(matches!(
            parse(&json!({"actions":[]})),
            Err(Failure::Format)
        ));
        let mut value = fixture("Fixture Account", json!([]));
        value["responseContext"] = json!({"mainAppWebResponseContext":{"loggedOut":true}});
        assert!(matches!(parse(&value), Err(Failure::Stop(_))));
    }
}
