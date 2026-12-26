//! The code of every error and warning, each with a page in `docs/errors/`.

macro_rules! codes {
    ($($code:ident)*) => {
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
        pub enum Code {
            $($code),*
        }

        impl Code {
            pub const ALL: &[Code] = &[$(Code::$code),*];

            pub fn as_str(self) -> &'static str {
                match self {
                    $(Code::$code => stringify!($code)),*
                }
            }

            /// Codes with a `W` are warnings.
            pub fn severity(self) -> Severity {
                if self.as_str().starts_with('W') { Severity::Warning } else { Severity::Error }
            }

            /// The page shown by `crust explain`.
            pub fn explanation(self) -> &'static str {
                match self {
                    $(Code::$code => include_str!(concat!("../../../docs/errors/", stringify!($code), ".md"))),*
                }
            }
        }
    };
}

/// How bad a mistake is.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Severity {
    /// The program can't be built.
    Error,
    /// The program can be built, but it probably doesn't do what was meant.
    Warning,
}

impl Severity {
    pub fn name(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
        }
    }
}

codes! {
    E0001 E0002 E0003 E0004
    E0100 E0101 E0102 E0103 E0105 E0106
    E0200 E0201 E0202 E0203 E0204 E0205 E0206 E0207 E0208 E0209 E0210 E0211 E0212
    E0213
    E0300 E0301 E0303 E0304 E0305 E0306 E0307 E0308 E0309 E0310
    E0311 E0312 E0313 E0314 E0315 E0316 E0317 E0318
    E0319 E0320 E0321 E0322 E0323 E0324
    W0001 W0002
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_code_has_an_explanation() {
        for code in Code::ALL {
            let page = code.explanation();
            assert!(page.len() > 80, "{} is too short", code.as_str());
            assert!(
                page.starts_with(&format!("# {}: ", code.as_str())),
                "{} has the wrong title",
                code.as_str()
            );
            assert_eq!(
                page.matches("```crust").count(),
                2,
                "{} needs a wrong and a corrected example",
                code.as_str()
            );
        }
    }
}
