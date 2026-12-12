/// Why bytes could not be decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    UnexpectedEnd,
    TrailingBytes,
    InvalidUtf8,
    UnknownEnumValue { type_name: &'static str, value: u32 },
    BadVariantIndex(u8),
    Untyped,
    BadSync(u8),
    BadVersion(u16),
    BadPduType(u8),
    BadSize,
    BadKeepAlive,
    PduTooLarge(u32),
    ParameterCount { expected: u8, found: u8 },
}

/// Why a value could not be encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncodeError {
    TooLong { what: &'static str, len: usize },
    RaggedRows,
    Untyped,
}
