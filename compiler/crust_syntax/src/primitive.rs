//! The types that are built into the language.

macro_rules! primitive_types {
    ($($variant:ident $name:literal)*) => {
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        pub enum PrimitiveType {
            $($variant),*
        }

        impl PrimitiveType {
            pub const ALL: &[PrimitiveType] = &[$(PrimitiveType::$variant),*];

            pub fn name(self) -> &'static str {
                match self {
                    $(PrimitiveType::$variant => $name),*
                }
            }
        }
    };
}

primitive_types! {
    I8 "i8" I16 "i16" I32 "i32" I64 "i64" Isize "isize"
    U8 "u8" U16 "u16" U32 "u32" U64 "u64" Usize "usize"
    F32 "f32" F64 "f64"
    Bool "bool" Char "char" Str "str"
}

impl PrimitiveType {
    pub fn is_float(self) -> bool {
        matches!(self, Self::F32 | Self::F64)
    }

    pub fn is_integer(self) -> bool {
        !matches!(self, Self::F32 | Self::F64 | Self::Bool | Self::Char | Self::Str)
    }
}

/// Finds a built-in type by its name.
pub fn primitive(name: &str) -> Option<PrimitiveType> {
    PrimitiveType::ALL.iter().copied().find(|ty| ty.name() == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primitive_types_are_found_by_name() {
        assert_eq!(primitive("u8"), Some(PrimitiveType::U8));
        assert_eq!(primitive("bool"), Some(PrimitiveType::Bool));
        assert_eq!(primitive("int"), None);
        assert_eq!(PrimitiveType::Usize.name(), "usize");
    }
}
