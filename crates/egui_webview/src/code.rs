//! Newtypes for source code in the languages of the web.

/// A CSS style sheet.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Css(pub String);

/// `JavaScript` source code.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct JavaScript(pub String);

/// Implements the same conversions for each newtype, so they stay in sync.
macro_rules! impl_code_newtype {
    ($name:ident) => {
        impl From<String> for $name {
            #[inline]
            fn from(code: String) -> Self {
                Self(code)
            }
        }

        impl From<&str> for $name {
            #[inline]
            fn from(code: &str) -> Self {
                Self(code.to_owned())
            }
        }

        impl AsRef<str> for $name {
            #[inline]
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl AsMut<str> for $name {
            #[inline]
            fn as_mut(&mut self) -> &mut str {
                &mut self.0
            }
        }
    };
}

impl_code_newtype!(Css);
impl_code_newtype!(JavaScript);
