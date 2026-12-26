//! Navidrome's smart-playlist criteria DSL (`model/criteria`), the same JSON
//! a `.nsp` file holds and the native API carries as a playlist's `rules`:
//! one top-level `all`/`any` group of operator objects such as
//! `{"is": {"mood": "happy"}}`, plus `sort`, `order`, and `limit`.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::num::NonZeroU32;
use std::str::FromStr;

use plugin_toolkit::prelude::*;
use plugin_toolkit::schemars::{json_schema, Schema, SchemaGenerator};
use plugin_toolkit::serde::de::Error as _;
use plugin_toolkit::serde::ser::SerializeMap;
use plugin_toolkit::serde::{Deserializer, Serializer};

/// A criteria field: one of Navidrome's built-in song columns, or any tag
/// mapped in Navidrome's `mappings.yaml` / `Tags` config (e.g. `mood`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Field {
    Title,
    Album,
    Artist,
    AlbumArtist,
    Genre,
    Year,
    Rating,
    Loved,
    PlayCount,
    LastPlayed,
    DateAdded,
    Duration,
    Bpm,
    Other(String),
}

impl Field {
    pub fn named(name: &str) -> Self {
        name.parse()
            .unwrap_or_else(|_| Self::Other(name.to_string()))
    }

    /// Navidrome coerces values on its boolean fields to `true`/`false`, so
    /// anything else would read back changed.
    fn is_boolean(&self) -> bool {
        matches!(
            self.as_str(),
            "loved" | "hascoverart" | "compilation" | "missing" | "albumloved" | "artistloved"
        )
    }

    fn as_str(&self) -> &str {
        match self {
            Self::Title => "title",
            Self::Album => "album",
            Self::Artist => "artist",
            Self::AlbumArtist => "albumartist",
            Self::Genre => "genre",
            Self::Year => "year",
            Self::Rating => "rating",
            Self::Loved => "loved",
            Self::PlayCount => "playcount",
            Self::LastPlayed => "lastplayed",
            Self::DateAdded => "dateadded",
            Self::Duration => "duration",
            Self::Bpm => "bpm",
            Self::Other(name) => name,
        }
    }
}

impl fmt::Display for Field {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Field {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, String> {
        let name = s.trim().to_lowercase();
        Ok(match name.as_str() {
            "" => return Err("criteria field name is empty".to_string()),
            "title" => Self::Title,
            "album" => Self::Album,
            "artist" => Self::Artist,
            "albumartist" => Self::AlbumArtist,
            "genre" => Self::Genre,
            "year" => Self::Year,
            "rating" => Self::Rating,
            "loved" => Self::Loved,
            "playcount" => Self::PlayCount,
            "lastplayed" => Self::LastPlayed,
            "dateadded" => Self::DateAdded,
            "duration" => Self::Duration,
            "bpm" => Self::Bpm,
            _ => Self::Other(name),
        })
    }
}

/// One `field: value` pair, written on the wire as a single-key object.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldIs<V> {
    pub field: Field,
    pub value: V,
}

impl<V> FieldIs<V> {
    pub fn new(field: Field, value: V) -> Self {
        Self { field, value }
    }
}

impl<V: Serialize> Serialize for FieldIs<V> {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        let mut map = s.serialize_map(Some(1))?;
        map.serialize_entry(self.field.as_str(), &self.value)?;
        map.end()
    }
}

impl<'de, V: Deserialize<'de>> Deserialize<'de> for FieldIs<V> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let mut entries = BTreeMap::<String, V>::deserialize(d)?.into_iter();
        match (entries.next(), entries.next()) {
            (Some((field, value)), None) => Ok(Self {
                field: field.parse().map_err(D::Error::custom)?,
                value,
            }),
            _ => Err(D::Error::custom(
                "expected an object with exactly one field",
            )),
        }
    }
}

impl<V: JsonSchema> JsonSchema for FieldIs<V> {
    fn schema_name() -> Cow<'static, str> {
        format!("FieldIs_{}", V::schema_name()).into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "object",
            "minProperties": 1,
            "maxProperties": 1,
            "additionalProperties": generator.subschema_for::<V>(),
        })
    }
}

#[orca_struct]
#[derive(Debug, Clone, PartialEq)]
#[serde(untagged)]
pub enum RuleValue {
    Bool(bool),
    Number(f64),
    Text(String),
}

#[orca_struct]
#[orca(
    description = "A playlist reference for `inPlaylist`/`notInPlaylist`, by id or `.nsp`/m3u path."
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistRef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[orca_struct]
#[derive(Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Rule {
    Is(FieldIs<RuleValue>),
    IsNot(FieldIs<RuleValue>),
    Gt(FieldIs<RuleValue>),
    Lt(FieldIs<RuleValue>),
    Contains(FieldIs<String>),
    NotContains(FieldIs<String>),
    StartsWith(FieldIs<String>),
    EndsWith(FieldIs<String>),
    InTheRange(FieldIs<[RuleValue; 2]>),
    #[orca(description = "Dates as `YYYY-MM-DD`.")]
    Before(FieldIs<String>),
    After(FieldIs<String>),
    #[orca(description = "Days.")]
    InTheLast(FieldIs<u32>),
    NotInTheLast(FieldIs<u32>),
    InPlaylist(PlaylistRef),
    NotInPlaylist(PlaylistRef),
    IsPresent(FieldIs<bool>),
    IsMissing(FieldIs<bool>),
    All(Vec<Rule>),
    Any(Vec<Rule>),
}

impl Rule {
    pub fn tag_is(tag: &str, value: &str) -> Self {
        Self::Is(FieldIs::new(
            Field::named(tag),
            RuleValue::Text(value.to_string()),
        ))
    }

    fn validate(&self) -> Result<()> {
        match self {
            Self::Is(c) | Self::IsNot(c) | Self::Gt(c) | Self::Lt(c)
                if c.field.is_boolean() && !matches!(c.value, RuleValue::Bool(_)) =>
            {
                bail!("field '{}' takes true or false", c.field)
            }
            Self::All(rules) | Self::Any(rules) => rules.iter().try_for_each(Self::validate),
            _ => Ok(()),
        }
    }
}

#[orca_struct]
#[derive(Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Group {
    All(Vec<Rule>),
    Any(Vec<Rule>),
}

#[orca_struct]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SortOrder {
    Asc,
    Desc,
}

#[orca_struct]
#[derive(Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Criteria {
    #[serde(flatten)]
    pub group: Group,
    #[orca(description = "Field name(s), comma-separated, `-` prefix to reverse; or `random`.")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<SortOrder>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<NonZeroU32>,
    #[orca(description = "Percent of matching songs, 1–100; ignored when `limit` is set.")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_percent: Option<NonZeroU32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u32>,
    #[orca(description = "How long Navidrome caches the evaluated tracks, e.g. `1h`.")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_delay: Option<String>,
}

impl Criteria {
    pub fn all(rules: Vec<Rule>) -> Self {
        Self::of(Group::All(rules))
    }

    pub fn any(rules: Vec<Rule>) -> Self {
        Self::of(Group::Any(rules))
    }

    fn of(group: Group) -> Self {
        Self {
            group,
            sort: None,
            order: None,
            limit: None,
            limit_percent: None,
            offset: None,
            refresh_delay: None,
        }
    }

    /// Rejects values Navidrome would clamp or coerce, so the stored rules
    /// read back equal to these.
    pub fn validate(&self) -> Result<()> {
        if self.limit_percent.is_some_and(|p| p.get() > 100) {
            bail!("limitPercent must be between 1 and 100");
        }
        let (Group::All(rules) | Group::Any(rules)) = &self.group;
        rules.iter().try_for_each(Rule::validate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plugin_toolkit::serde_json;

    #[test]
    fn criteria_round_trips_navidrome_json() {
        let wire = json!({
            "all": [
                {"inTheLast": {"dateadded": 30}},
                {"isPresent": {"mood": true}},
                {"any": [{"is": {"mood": "happy"}}, {"gt": {"rating": 3.5}}]}
            ],
            "sort": "dateadded",
            "order": "desc",
            "limit": 100,
            "offset": 10,
            "refreshDelay": "1h"
        });
        let c: Criteria = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(
            c.group,
            Group::All(vec![
                Rule::InTheLast(FieldIs::new(Field::DateAdded, 30)),
                Rule::IsPresent(FieldIs::new(Field::named("mood"), true)),
                Rule::Any(vec![
                    Rule::tag_is("mood", "happy"),
                    Rule::Gt(FieldIs::new(Field::Rating, RuleValue::Number(3.5))),
                ]),
            ])
        );
        assert_eq!(c.order, Some(SortOrder::Desc));
        assert_eq!(serde_json::to_value(&c).unwrap(), wire);
    }

    #[test]
    fn known_field_names_parse_to_columns_and_others_to_tags() {
        assert_eq!(Field::named("DateAdded"), Field::DateAdded);
        assert_eq!(Field::named("energy"), Field::Other("energy".into()));
    }

    #[test]
    fn validation_rejects_non_bool_boolean_fields_and_oversized_percent() {
        let loved = |v| Criteria::all(vec![Rule::Is(FieldIs::new(Field::Loved, v))]);
        assert!(loved(RuleValue::Bool(true)).validate().is_ok());
        let e = loved(RuleValue::Text("yes".into())).validate().unwrap_err();
        assert!(e.to_string().contains("loved"), "{e}");
        let mut c = loved(RuleValue::Bool(true));
        c.limit_percent = NonZeroU32::new(101);
        assert!(c.validate().is_err());
    }

    #[test]
    fn a_condition_with_two_fields_is_rejected() {
        let e = serde_json::from_value::<Rule>(json!({"is": {"mood": "sad", "energy": "low"}}))
            .unwrap_err();
        assert!(e.to_string().contains("exactly one field"), "{e}");
    }
}
