//! Newtypes for source code in the languages of the web.

/// A CSS style sheet.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Css(pub String);

/// `JavaScript` source code.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct JavaScript(pub String);

impl From<String> for JavaScript {
    #[inline]
    fn from(script: String) -> Self {
        Self(script)
    }
}

impl From<&str> for JavaScript {
    #[inline]
    fn from(script: &str) -> Self {
        Self(script.to_owned())
    }
}
