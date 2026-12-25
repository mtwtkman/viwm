//! Startup-only exact app ID and optional compiled title regex matching.
//! Rules are checked only at application metadata/first-buffer events.
use crate::{floating::FloatGeometry, layout::TileRect};
use regex_lite::{Regex, RegexBuilder};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Measure {
    Pixels(u32),
    Percent(u32),
}

impl Measure {
    fn parse(text: &str, size: bool) -> Result<Self, &'static str> {
        let (number, percent) =
            if let Some(value) = text.strip_suffix("ppt").or_else(|| text.strip_suffix('%')) {
                (value, true)
            } else {
                (text.strip_suffix("px").unwrap_or(text), false)
            };
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
            return Err("expected a nonnegative integer with px or ppt units");
        }
        let value: u32 = number.parse().map_err(|_| "invalid measure")?;
        if (size && value == 0) || value > if percent { 100 } else { 1_000_000 } {
            return Err("measure is outside the permitted range");
        }
        Ok(if percent {
            Self::Percent(value)
        } else {
            Self::Pixels(value)
        })
    }

    fn resolve(self, extent: i32) -> i32 {
        match self {
            Self::Pixels(value) => value as i32,
            Self::Percent(value) => (i64::from(extent) * i64::from(value) / 100) as i32,
        }
    }
}

fn pair(value: &str, size: bool) -> Result<(Measure, Measure), &'static str> {
    let (x, y) = value
        .split_once(',')
        .ok_or("expected two comma-separated measures")?;
    Ok((Measure::parse(x, size)?, Measure::parse(y, size)?))
}

#[derive(Debug)]
pub(crate) struct FloatRule {
    app_id: String,
    title: Option<Regex>,
    size: Option<(Measure, Measure)>,
    position: Option<(Measure, Measure)>,
}

impl FloatRule {
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        let args =
            crate::startup::parse_launcher_command(text).map_err(|error| error.to_string())?;
        let (first, rest) = args.split_first().ok_or("missing app_id")?;
        let id = first.strip_prefix("app_id=").unwrap_or(first);
        if id.is_empty()
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            return Err("app_id must be an exact identifier".into());
        }
        let mut rule = Self {
            app_id: id.to_owned(),
            title: None,
            size: None,
            position: None,
        };
        for arg in rest {
            let (key, value) = arg.split_once('=').ok_or("expected key=value")?;
            match key {
                "title" if rule.title.is_none() && !value.is_empty() => {
                    rule.title = Some(
                        RegexBuilder::new(value)
                            .size_limit(1024 * 1024)
                            .build()
                            .map_err(|error| format!("invalid title regex: {error}"))?,
                    );
                }
                "size" if rule.size.is_none() => rule.size = Some(pair(value, true)?),
                "position" if rule.position.is_none() => rule.position = Some(pair(value, false)?),
                _ => return Err(format!("invalid or duplicate float rule field: {key}")),
            }
        }
        Ok(rule)
    }

    pub(crate) fn same_selector(&self, other: &Self) -> bool {
        self.app_id == other.app_id
            && self.title.as_ref().map(Regex::as_str) == other.title.as_ref().map(Regex::as_str)
    }

    pub(crate) fn matches(&self, app_id: &str, title: Option<&str>) -> bool {
        self.app_id == app_id
            && self
                .title
                .as_ref()
                .is_none_or(|regex| title.is_some_and(|title| regex.is_match(title)))
    }

    pub(crate) fn geometry(&self, bounds: TileRect) -> FloatGeometry {
        let convert =
            |(x, y): (Measure, Measure)| (x.resolve(bounds.size.w), y.resolve(bounds.size.h));
        let size = self.size.map(convert).unwrap_or((
            (bounds.size.w * 2 / 3).max(1),
            (bounds.size.h * 2 / 3).max(1),
        ));
        FloatGeometry::sized(bounds, size, self.position.map(convert))
    }
}

impl PartialEq for FloatRule {
    fn eq(&self, other: &Self) -> bool {
        self.same_selector(other) && self.size == other.size && self.position == other.position
    }
}

impl Eq for FloatRule {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_app_id_and_compiled_title_patterns_resolve_relative_geometry() {
        let pip = FloatRule::parse(
            "firefox title='^Picture-in-Picture$' size=10ppt,10ppt position=90ppt,90ppt",
        )
        .unwrap();
        let extension = FloatRule::parse("firefox title='Extension:.*Bitwarden.*'").unwrap();
        assert!(pip.matches("firefox", Some("Picture-in-Picture")));
        assert!(!pip.matches("firefox", Some("not Picture-in-Picture")));
        assert!(!pip.matches("Firefox", Some("Picture-in-Picture")));
        assert!(!pip.matches("firefox", None));
        assert!(extension.matches("firefox", Some("Extension: My Bitwarden extension")));
        assert!(!extension.matches("chromium", Some("Extension: Bitwarden")));
        let bounds = TileRect::new((3840, 24).into(), (1920, 1000).into());
        assert_eq!(
            pip.geometry(bounds).resolve(bounds),
            TileRect::new((5568, 924).into(), (192, 100).into())
        );
        assert_eq!(extension.geometry(bounds), FloatGeometry::centered(bounds));
        let legacy = FloatRule::parse("foot").unwrap();
        assert!(legacy.matches("foot", None));
        assert!(!legacy.matches("foot-server", None));
    }

    #[test]
    fn size_and_position_are_clipped_to_output_and_mixed_units_are_supported() {
        let rule = FloatRule::parse("app_id=foo size=320px,25% position=95ppt,30px").unwrap();
        let bounds = TileRect::new((-640, 24).into(), (640, 480).into());
        assert_eq!(
            rule.geometry(bounds).resolve(bounds),
            TileRect::new((-320, 54).into(), (320, 120).into())
        );
        let rule = FloatRule::parse("foo size=2000px,2000px position=100ppt,100ppt").unwrap();
        assert_eq!(rule.geometry(bounds).resolve(bounds), bounds);
    }

    #[test]
    fn invalid_patterns_fields_and_measures_are_rejected() {
        for input in [
            "foo title='('",
            "foo title='a' title='b'",
            "foo title=''",
            "foo size=0ppt,10ppt",
            "foo size=101ppt,10ppt",
            "foo position=-10px,5px",
            "foo position=10ppt",
            "foo size=10,20 position=10,20 position=20,30",
            "foo unknown=10",
            "foo*",
        ] {
            assert!(FloatRule::parse(input).is_err(), "{input}");
        }
    }
}
