//! Why the browser can't do what the `<iframe>` backend asks of it.

/// An error of the `<iframe>` backend, which shows pages on the web.
///
/// It is in [`crate::Error::Backend`].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum WebError {
    /// The [`eframe::EmbeddedViews`] aren't attached to a canvas, so there is no place for
    /// the page.
    NoCanvas,

    /// The app doesn't run in a `window`. A web worker has none.
    NoWindow,

    /// The `window` has no `document`.
    NoDocument,

    /// The `<iframe>` has no page to run a script in.
    NoPage,

    /// The browser threw an exception.
    Exception {
        /// The name of the exception, such as `SecurityError` for a script in a cross-origin
        /// page. Empty if what was thrown is not an `Error` object.
        name: String,

        /// The message of the exception, or what was thrown if it is not an `Error` object.
        message: String,
    },
}

impl std::fmt::Display for WebError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoCanvas => f.write_str("The embedded views aren't attached to a canvas"),
            Self::NoWindow => f.write_str("No window"),
            Self::NoDocument => f.write_str("No document"),
            Self::NoPage => f.write_str("The iframe has no page"),
            Self::Exception { name, message } if name.is_empty() => f.write_str(message),
            Self::Exception { name, message } => write!(f, "{name}: {message}"),
        }
    }
}

impl From<WebError> for crate::Error {
    fn from(err: WebError) -> Self {
        Self::backend(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exception_without_a_name_is_only_its_message() {
        let mut exception = WebError::Exception {
            name: "SecurityError".to_owned(),
            message: "Blocked a frame".to_owned(),
        };
        assert_eq!(exception.to_string(), "SecurityError: Blocked a frame");

        if let WebError::Exception { name, .. } = &mut exception {
            name.clear();
        }
        assert_eq!(exception.to_string(), "Blocked a frame");
    }
}
