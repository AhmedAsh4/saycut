//! One edit as it is asked for, by the model, a script or an agent.
//!
//! `EditSpec` is the flat form that crosses every boundary; its JSON schema stays small enough to
//! repeat in several tools. `Action` is the checked form, and the only one that can be applied.

use crate::error::EditError;
use crate::time::{Micros, parse_time};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

macro_rules! choices {
    ($(#[$doc:meta])* $name:ident { $($variant:ident = $text:literal),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
        #[schemars(inline)]
        pub enum $name { $(#[serde(rename = $text)] $variant),+ }

        impl $name {
            #[allow(dead_code, reason = "not every list is searched")]
            pub(crate) const ALL: [Self; [$(Self::$variant),+].len()] = [$(Self::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }
        }
    };
}

choices!(ActionName {
    Trim = "trim", Keep = "keep", Cut = "cut", Reframe = "reframe", Resize = "resize", Speed = "speed",
    Volume = "volume", Turn = "turn", Effect = "effect", Compress = "compress", Export = "export",
});
choices!(TrimMode {
    RemoveStart = "remove_start", RemoveEnd = "remove_end", KeepStart = "keep_start", KeepEnd = "keep_end",
});
choices!(Fit { Crop = "crop", Pad = "pad" });
choices!(Ratio { Vertical = "9:16", Widescreen = "16:9", Square = "1:1", Portrait = "4:5" });
choices!(Turn { Left = "left", Right = "right", UpsideDown = "upside_down", Mirror = "mirror" });
choices!(Effect { BlackAndWhite = "black_and_white", Reverse = "reverse", FadeIn = "fade_in", FadeOut = "fade_out" });
choices!(Format { Gif = "gif", Mp3 = "mp3" });

impl Ratio {
    pub fn value(self) -> f64 {
        match self {
            Self::Vertical => 9.0 / 16.0,
            Self::Widescreen => 16.0 / 9.0,
            Self::Square => 1.0,
            Self::Portrait => 4.0 / 5.0,
        }
    }
}

/// One edit. Each action uses only its own fields: trim(mode, time), keep and cut(from, to),
/// reframe(ratio, fit, optional x and y), resize(height), speed(factor), volume(percent), turn(how),
/// effect(name), compress(mb), export(format). Times look like 10s, 1m30s or 1:30.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(inline)]
pub struct EditSpec {
    pub action: ActionName,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<TrimMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ratio: Option<Ratio>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fit: Option<Fit>,
    /// Crop to 0 left, 0.5 middle, 1 right
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    /// Crop to 0 top, 1 bottom
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    /// 360, 480, 720 or 1080
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// 0.1 to 10
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub factor: Option<f64>,
    /// 0 is mute
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub how: Option<Turn>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<Effect>,
    /// Largest file size
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mb: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<Format>,
}

/// A checked edit. Times are lengths or positions in the video the request was made about.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Trim {
        mode: TrimMode,
        time: Micros,
    },
    Keep {
        from: Micros,
        to: Micros,
    },
    Cut {
        from: Micros,
        to: Micros,
    },
    /// `x` and `y` place the crop, from 0 to 1.
    Reframe {
        ratio: Ratio,
        fit: Fit,
        x: f64,
        y: f64,
    },
    /// The short side in pixels, so 720 means 720p for vertical video too.
    Resize {
        height: u32,
    },
    Speed {
        factor: f64,
    },
    Volume {
        percent: f64,
    },
    Turn(Turn),
    Effect(Effect),
    Compress {
        mb: f64,
    },
    Export(Format),
}

pub(crate) const HEIGHTS: [u32; 4] = [360, 480, 720, 1080];

impl TryFrom<&EditSpec> for Action {
    type Error = EditError;

    fn try_from(spec: &EditSpec) -> Result<Self, EditError> {
        spec.refuse_stray_fields()?;
        Ok(match spec.action {
            ActionName::Trim => Self::Trim {
                mode: spec.need("mode", spec.mode)?,
                time: spec.time("time", &spec.time)?,
            },
            ActionName::Keep => {
                let (from, to) = spec.range()?;
                Self::Keep { from, to }
            }
            ActionName::Cut => {
                let (from, to) = spec.range()?;
                Self::Cut { from, to }
            }
            ActionName::Reframe => Self::Reframe {
                ratio: spec.need("ratio", spec.ratio)?,
                fit: spec.need("fit", spec.fit)?,
                x: within("x", spec.x.unwrap_or(0.5), 0.0, 1.0)?,
                y: within("y", spec.y.unwrap_or(0.5), 0.0, 1.0)?,
            },
            ActionName::Resize => {
                let height = spec.need("height", spec.height)?;
                if !HEIGHTS.contains(&height) {
                    return Err(EditError::Invalid(format!(
                        "`height` is {height} but must be 360, 480, 720 or 1080."
                    )));
                }
                Self::Resize { height }
            }
            ActionName::Speed => Self::Speed {
                factor: within("factor", spec.need("factor", spec.factor)?, 0.1, 10.0)?,
            },
            ActionName::Volume => Self::Volume {
                percent: within("percent", spec.need("percent", spec.percent)?, 0.0, 1000.0)?,
            },
            ActionName::Turn => Self::Turn(spec.need("how", spec.how)?),
            ActionName::Effect => Self::Effect(spec.need("name", spec.name)?),
            ActionName::Compress => Self::Compress {
                mb: within("mb", spec.need("mb", spec.mb)?, 0.1, 5000.0)?,
            },
            ActionName::Export => Self::Export(spec.need("format", spec.format)?),
        })
    }
}

pub(crate) fn within(field: &str, value: f64, low: f64, high: f64) -> Result<f64, EditError> {
    if (low..=high).contains(&value) {
        return Ok(value);
    }
    Err(EditError::Invalid(format!(
        "`{field}` is {value} but must be from {low} to {high}."
    )))
}

impl EditSpec {
    fn need<T>(&self, field: &str, value: Option<T>) -> Result<T, EditError> {
        value
            .ok_or_else(|| EditError::Invalid(format!("{} needs `{field}`.", self.action.as_str())))
    }

    fn time(&self, field: &str, value: &Option<String>) -> Result<Micros, EditError> {
        let text = self.need(field, value.as_deref())?;
        parse_time(text).ok_or_else(|| {
            EditError::Invalid(format!(
                "`{field}` is {text:?} but must be a time such as 10s, 1m30s or 1:30."
            ))
        })
    }

    fn range(&self) -> Result<(Micros, Micros), EditError> {
        let (from, to) = (self.time("from", &self.from)?, self.time("to", &self.to)?);
        if from < to {
            return Ok((from, to));
        }
        Err(EditError::Invalid(
            "`from` must be earlier than `to`.".into(),
        ))
    }

    fn refuse_stray_fields(&self) -> Result<(), EditError> {
        let allowed: &[&str] = match self.action {
            ActionName::Trim => &["mode", "time"],
            ActionName::Keep | ActionName::Cut => &["from", "to"],
            ActionName::Reframe => &["ratio", "fit", "x", "y"],
            ActionName::Resize => &["height"],
            ActionName::Speed => &["factor"],
            ActionName::Volume => &["percent"],
            ActionName::Turn => &["how"],
            ActionName::Effect => &["name"],
            ActionName::Compress => &["mb"],
            ActionName::Export => &["format"],
        };
        let given = [
            ("mode", self.mode.is_some()),
            ("time", self.time.is_some()),
            ("from", self.from.is_some()),
            ("to", self.to.is_some()),
            ("ratio", self.ratio.is_some()),
            ("fit", self.fit.is_some()),
            ("x", self.x.is_some()),
            ("y", self.y.is_some()),
            ("height", self.height.is_some()),
            ("factor", self.factor.is_some()),
            ("percent", self.percent.is_some()),
            ("how", self.how.is_some()),
            ("name", self.name.is_some()),
            ("mb", self.mb.is_some()),
            ("format", self.format.is_some()),
        ];
        match given
            .iter()
            .find(|(field, set)| *set && !allowed.contains(field))
        {
            None => Ok(()),
            Some((field, _)) => Err(EditError::Invalid(format!(
                "{} doesn't take `{field}`, only `{}`.",
                self.action.as_str(),
                allowed.join("`, `")
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(json: &str) -> Result<Action, String> {
        let spec: EditSpec = serde_json::from_str(json).map_err(|e| e.to_string())?;
        Action::try_from(&spec).map_err(|e| e.to_string())
    }

    #[test]
    fn accepts_the_documented_examples() {
        assert_eq!(
            check(r#"{"action":"trim","mode":"remove_start","time":"10s"}"#),
            Ok(Action::Trim {
                mode: TrimMode::RemoveStart,
                time: 10_000_000
            })
        );
        assert_eq!(
            check(r#"{"action":"reframe","ratio":"9:16","fit":"crop"}"#),
            Ok(Action::Reframe {
                ratio: Ratio::Vertical,
                fit: Fit::Crop,
                x: 0.5,
                y: 0.5
            })
        );
    }

    #[test]
    fn errors_say_what_is_allowed() {
        for (json, message) in [
            (
                r#"{"action":"trim","mode":"remove_start"}"#,
                "trim needs `time`.",
            ),
            (
                r#"{"action":"trim","mode":"keep_end","time":"soon"}"#,
                "`time` is \"soon\" but must be a time such as 10s, 1m30s or 1:30.",
            ),
            (
                r#"{"action":"cut","from":"0:20","to":"0:10"}"#,
                "`from` must be earlier than `to`.",
            ),
            (
                r#"{"action":"resize","height":500}"#,
                "`height` is 500 but must be 360, 480, 720 or 1080.",
            ),
            (
                r#"{"action":"speed","factor":0}"#,
                "`factor` is 0 but must be from 0.1 to 10.",
            ),
            (
                r#"{"action":"speed","factor":2,"mb":3}"#,
                "speed doesn't take `mb`, only `factor`.",
            ),
        ] {
            assert_eq!(check(json), Err(message.into()));
        }
        let unknown = check(r#"{"action":"trim","mode":"start","time":"1s"}"#).unwrap_err();
        assert!(unknown.contains("remove_start"), "{unknown}");
        assert!(check(r#"{"action":"trim","colour":"red"}"#).is_err());
    }

    #[test]
    fn schema_stays_small() {
        let schema = serde_json::to_string(&schemars::schema_for!(EditSpec)).unwrap();
        assert!(schema.len() < 1700, "{} chars: {schema}", schema.len());
    }
}
