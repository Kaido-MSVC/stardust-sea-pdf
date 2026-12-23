//! 簡單字型的標準編碼（ISO 32000-1 附錄 D），由字碼取得字形名稱。
//!
//! read-fonts 0.41.0 的 `IsoLatin1` 名稱表整段位移，因此 0x80 以上另行列出。

use skrifa::raw::ps::encoding::PredefinedEncoding;

/// PDF 預先定義的基礎編碼，以及 Type 1 字型內建的 `ISOLatin1Encoding`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Base {
    WinAnsi,
    MacRoman,
    MacExpert,
    Standard,
    IsoLatin1,
}

impl Base {
    pub(super) fn from_name(name: &[u8]) -> Option<Self> {
        match name {
            b"WinAnsiEncoding" => Some(Self::WinAnsi),
            b"MacRomanEncoding" => Some(Self::MacRoman),
            b"MacExpertEncoding" => Some(Self::MacExpert),
            b"StandardEncoding" => Some(Self::Standard),
            _ => None,
        }
    }

    /// 字碼對應的字形名稱。編碼沒有定義時為 `None`。
    pub(super) fn name(self, code: u32) -> Option<&'static str> {
        let code = u8::try_from(code).ok()?;
        let name = match (self, code) {
            // 上游的 Expert 編碼與 MacExpertEncoding 的字碼不同，不可代用。
            (Self::MacExpert, _) => return None,
            (Self::IsoLatin1, 0x2d) => "minus",
            (Self::Standard, _) | (Self::IsoLatin1, 0x20..=0x7e) => {
                PredefinedEncoding::Standard.name(code)
            }
            (Self::IsoLatin1, 0x90..=0x9f) => {
                ISO_ACCENTS.split(' ').nth(usize::from(code - 0x90))?
            }
            (_, 0x27) => "quotesingle",
            (_, 0x60) => "grave",
            (_, 0x2d) => "hyphen",
            (_, 0x20..=0x7e) => PredefinedEncoding::Standard.name(code),
            (Self::WinAnsi, 0x7f) => "bullet",
            (Self::WinAnsi, 0x80..=0x9f) => WIN_ANSI.split(' ').nth(usize::from(code - 0x80))?,
            (Self::WinAnsi | Self::IsoLatin1, 0xa0..) => {
                LATIN1.split(' ').nth(usize::from(code - 0xa0))?
            }
            (Self::MacRoman, 0x80..) => MAC_ROMAN.split(' ').nth(usize::from(code - 0x80))?,
            _ => return None,
        };
        (!matches!(name, "" | ".notdef")).then_some(name)
    }
}

/// `WinAnsiEncoding` 的 0x80 至 0x9F。未使用的字碼依規格為 `bullet`。
const WIN_ANSI: &str = "Euro bullet quotesinglbase florin quotedblbase ellipsis dagger daggerdbl \
    circumflex perthousand Scaron guilsinglleft OE bullet Zcaron bullet \
    bullet quoteleft quoteright quotedblleft quotedblright bullet endash emdash \
    tilde trademark scaron guilsinglright oe bullet zcaron Ydieresis";

/// `ISOLatin1Encoding` 的 0x90 至 0x9F。
const ISO_ACCENTS: &str = "dotlessi grave acute circumflex tilde macron breve dotaccent \
    dieresis .notdef ring cedilla .notdef hungarumlaut ogonek caron";

/// Latin-1 的 0xA0 至 0xFF，`WinAnsiEncoding` 與 `ISOLatin1Encoding` 相同。
const LATIN1: &str = "space exclamdown cent sterling currency yen brokenbar section \
    dieresis copyright ordfeminine guillemotleft logicalnot hyphen registered macron \
    degree plusminus twosuperior threesuperior acute mu paragraph periodcentered \
    cedilla onesuperior ordmasculine guillemotright onequarter onehalf threequarters questiondown \
    Agrave Aacute Acircumflex Atilde Adieresis Aring AE Ccedilla \
    Egrave Eacute Ecircumflex Edieresis Igrave Iacute Icircumflex Idieresis \
    Eth Ntilde Ograve Oacute Ocircumflex Otilde Odieresis multiply \
    Oslash Ugrave Uacute Ucircumflex Udieresis Yacute Thorn germandbls \
    agrave aacute acircumflex atilde adieresis aring ae ccedilla \
    egrave eacute ecircumflex edieresis igrave iacute icircumflex idieresis \
    eth ntilde ograve oacute ocircumflex otilde odieresis divide \
    oslash ugrave uacute ucircumflex udieresis yacute thorn ydieresis";

/// `MacRomanEncoding` 的 0x80 至 0xFF。
const MAC_ROMAN: &str = "Adieresis Aring Ccedilla Eacute Ntilde Odieresis Udieresis aacute \
    agrave acircumflex adieresis atilde aring ccedilla eacute egrave \
    ecircumflex edieresis iacute igrave icircumflex idieresis ntilde oacute \
    ograve ocircumflex odieresis otilde uacute ugrave ucircumflex udieresis \
    dagger degree cent sterling section bullet paragraph germandbls \
    registered copyright trademark acute dieresis notequal AE Oslash \
    infinity plusminus lessequal greaterequal yen mu partialdiff summation \
    product pi integral ordfeminine ordmasculine Omega ae oslash \
    questiondown exclamdown logicalnot radical florin approxequal Delta guillemotleft \
    guillemotright ellipsis space Agrave Atilde Otilde OE oe \
    endash emdash quotedblleft quotedblright quoteleft quoteright divide lozenge \
    ydieresis Ydieresis fraction currency guilsinglleft guilsinglright fi fl \
    daggerdbl periodcentered quotesinglbase quotedblbase perthousand Acircumflex Ecircumflex Aacute \
    Edieresis Egrave Iacute Icircumflex Idieresis Igrave Oacute Ocircumflex \
    apple Ograve Uacute Ucircumflex Ugrave dotlessi circumflex tilde \
    macron breve dotaccent ring cedilla hungarumlaut ogonek caron";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_codes_resolve_to_their_standard_names() {
        assert_eq!(WIN_ANSI.split(' ').count(), 32);
        assert_eq!(MAC_ROMAN.split(' ').count(), 128);
        assert_eq!(LATIN1.split(' ').count(), 96);
        assert_eq!(ISO_ACCENTS.split(' ').count(), 16);
        for (base, code, name) in [
            (Base::WinAnsi, 0x41, Some("A")),
            (Base::WinAnsi, 0x27, Some("quotesingle")),
            (Base::WinAnsi, 0x80, Some("Euro")),
            (Base::WinAnsi, 0x9f, Some("Ydieresis")),
            (Base::WinAnsi, 0xe9, Some("eacute")),
            (Base::WinAnsi, 0xff, Some("ydieresis")),
            (Base::IsoLatin1, 0x2d, Some("minus")),
            (Base::IsoLatin1, 0xd7, Some("multiply")),
            (Base::IsoLatin1, 0x99, None),
            (Base::MacRoman, 0x8e, Some("eacute")),
            (Base::MacRoman, 0xca, Some("space")),
            (Base::MacRoman, 0xff, Some("caron")),
            (Base::Standard, 0x27, Some("quoteright")),
            (Base::Standard, 0x80, None),
            (Base::WinAnsi, 0x1f, None),
            (Base::MacExpert, 0x41, None),
            (Base::WinAnsi, 0x141, None),
        ] {
            assert_eq!(base.name(code), name, "{base:?} {code:#x}");
        }
    }
}
