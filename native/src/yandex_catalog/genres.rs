use serde_json::{json, Value};

pub(super) fn tags(genre: &str) -> &'static [&'static str] {
    match genre {
        "pop" => &["pop"],
        "allrock" => &["rock"],
        "indie" => &["indie"],
        "metal" => &["metal"],
        "alternative" => &["alternative"],
        "dance" => &["dance", "house", "techno", "disco", "club"],
        "electronics" => &["electron", "dubstep", "ambient", "idm", "dnb"],
        "rap" => &["rap", "hiphop", "grime"],
        "rnb" => &["rnb", "soul", "funk"],
        "jazz" => &["jazz"],
        "blues" => &["blues"],
        "reggae" => &["reggae"],
        "ska" => &["ska"],
        "punk" => &["punk"],
        "folk" => &["folk"],
        "estrada" => &["estrada"],
        "shanson" => &["shanson", "chanson"],
        "country" => &["country"],
        "soundtrack" => &["film", "soundtrack", "musical", "cinema", "movie"],
        "relax" => &["relax", "lounge", "meditation", "sleep", "calm", "chill"],
        "children" => &["kids", "lullaby", "child"],
        "classicalmusic" => &["classic", "neoclass", "orchestra", "symphony", "piano"],
        "naturesounds" => &["nature", "rain", "sea", "ocean", "forest"],
        "bard" => &["bard"],
        _ => &[],
    }
}

fn image_url(node: &Value) -> Option<&str> {
    let images = node.get("images")?;
    ["300x300", "208x208"].into_iter().find_map(|key| {
        images
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    })
}

pub(super) fn genres(rows: &[Value]) -> Vec<Value> {
    rows.iter()
        .filter_map(|row| {
            let id = row
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !tags(id).is_empty())?;
            let title = row.get("title").and_then(Value::as_str).unwrap_or("");
            let raw = image_url(row).or_else(|| {
                // У части метажанров images отсутствует, берем обложку первого поджанра.
                row.get("subGenres")
                    .and_then(Value::as_array)?
                    .iter()
                    .find_map(image_url)
            });
            let thumb = raw.map(super::thumbnail).unwrap_or_default();
            Some(json!({
                "id": id,
                "title": title,
                "thumbUrl": thumb,
            }))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_match_allowed_genres() {
        let all = [
            "pop",
            "allrock",
            "indie",
            "metal",
            "alternative",
            "dance",
            "electronics",
            "rap",
            "rnb",
            "jazz",
            "blues",
            "reggae",
            "ska",
            "punk",
            "folk",
            "estrada",
            "shanson",
            "country",
            "soundtrack",
            "relax",
            "children",
            "classicalmusic",
            "naturesounds",
            "bard",
        ];
        for id in all {
            assert!(!tags(id).is_empty(), "expected tags for {id}");
        }
        assert_eq!(tags("allrock"), &["rock"]);
        assert_eq!(
            tags("dance"),
            &["dance", "house", "techno", "disco", "club"]
        );
        assert_eq!(
            tags("classicalmusic"),
            &["classic", "neoclass", "orchestra", "symphony", "piano"]
        );
        assert!(tags("unknown").is_empty());
        assert!(tags("").is_empty());
    }

    #[test]
    fn genres_filters_and_selects_images() {
        let rows = vec![
            json!({
                "id": "pop",
                "title": "Поп",
                "images": {
                    "300x300": "http://avatars.yandex.net/pop-300.png",
                    "208x208": "http://avatars.yandex.net/pop-208.png"
                }
            }),
            json!({
                "id": "podcasts",
                "title": "Подкасты",
                "images": { "300x300": "http://avatars.yandex.net/pod.png" }
            }),
            json!({
                "id": "jazz",
                "title": null,
                "images": {
                    "300x300": "",
                    "208x208": "http://avatars.yandex.net/jazz-208.png"
                }
            }),
            json!({ "title": "Без id" }),
        ];

        assert_eq!(
            genres(&rows),
            vec![
                json!({
                    "id": "pop",
                    "title": "Поп",
                    "thumbUrl": "https://avatars.yandex.net/pop-300.png"
                }),
                json!({
                    "id": "jazz",
                    "title": "",
                    "thumbUrl": "https://avatars.yandex.net/jazz-208.png"
                }),
            ]
        );
    }

    #[test]
    fn genres_falls_back_to_subgenre_image_or_empty() {
        let rows = vec![
            json!({
                "id": "allrock",
                "title": "Рок",
                "images": null,
                "subGenres": [
                    { "id": "rusrock", "images": null },
                    { "id": "rock", "images": { "208x208": "http://avatars.yandex.net/rock-208.png" } },
                    { "id": "punk", "images": { "300x300": "http://avatars.yandex.net/punk-300.png" } }
                ]
            }),
            json!({
                "id": "bard",
                "title": "Авторская песня",
                "images": null,
                "subGenres": []
            }),
        ];

        assert_eq!(
            genres(&rows),
            vec![
                json!({
                    "id": "allrock",
                    "title": "Рок",
                    "thumbUrl": "https://avatars.yandex.net/rock-208.png"
                }),
                json!({
                    "id": "bard",
                    "title": "Авторская песня",
                    "thumbUrl": ""
                }),
            ]
        );
    }
}
