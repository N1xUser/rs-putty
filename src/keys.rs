//! Tables for the keyboard: the Compose key and the Cyrillic layout of Caps Lock.

/// Two typed characters followed by the one they produce.
const PAIRS: &str = "++# AA@ (([ //\\ ))] (-{ -)} /^| !!¡ C/¢ C|¢ L-£ L=₤ XO¤ X0¤ Y-¥ Y=¥ ||¦ SO§ S!§ S0§ \
    \"\"¨ CO© C0© A_ª <<« ,-¬ --\u{ad} RO® -^¯ 0^° +-± 2^² 3^³ ''´ /Uµ P!¶ .^· ,,¸ 1^¹ O_º \
    >>» 14¼ 12½ 34¾ ??¿ `AÀ 'AÁ ^AÂ ~AÃ \"AÄ *AÅ AEÆ ,CÇ `EÈ 'EÉ ^EÊ \"EË `IÌ 'IÍ ^IÎ \"IÏ \
    -DÐ ~NÑ `OÒ 'OÓ ^OÔ ~OÕ \"OÖ XX× /OØ `UÙ 'UÚ ^UÛ \"UÜ 'YÝ HTÞ ssß `aà 'aá ^aâ ~aã \"aä \
    *aå aeæ ,cç `eè 'eé ^eê \"eë `iì 'ií ^iî \"iï -dð ~nñ `oò 'oó ^oô ~oõ \"oö :-÷ o/ø `uù \
    'uú ^uû \"uü 'yý htþ \"yÿ oeœ OEŒ A-Ā a-ā C'Ć c'ć C^Ĉ c^ĉ E-Ē e-ē G^Ĝ g^ĝ G,Ģ g,ģ H^Ĥ h^ĥ \
    I~Ĩ i~ĩ I-Ī i-ī J^Ĵ j^ĵ K,Ķ k,ķ L'Ĺ l'ĺ L,Ļ l,ļ N'Ń n'ń N,Ņ n,ņ O-Ō o-ō R'Ŕ r'ŕ R,Ŗ r,ŗ \
    S'Ś s'ś S^Ŝ s^ŝ S,Ş s,ş T,Ţ t,ţ U~Ũ u~ũ U-Ū u-ū U*Ů u*ů W^Ŵ w^ŵ Y^Ŷ y^ŷ Y\"Ÿ Z'Ź z'ź G'Ǵ \
    g'ǵ N`Ǹ n`ǹ E,Ȩ e,ȩ Y-Ȳ y-ȳ D,Ḑ d,ḑ G-Ḡ g-ḡ H\"Ḧ h\"ḧ H,Ḩ h,ḩ K'Ḱ k'ḱ M'Ḿ m'ḿ P'Ṕ p'ṕ V~Ṽ \
    v~ṽ W`Ẁ w`ẁ W'Ẃ w'ẃ W\"Ẅ w\"ẅ X\"Ẍ x\"ẍ Z^Ẑ z^ẑ t\"ẗ w*ẘ y*ẙ E~Ẽ e~ẽ Y`Ỳ y`ỳ Y~Ỹ y~ỹ IJĲ \
    ijĳ LJǇ Ljǈ ljǉ NJǊ Njǋ njǌ DZǱ Dzǲ dzǳ ..‥ !!‼ ?!⁈ !?⁉ Rs₨ No№ SM℠ TM™ IIⅡ IVⅣ VIⅥ IXⅨ \
    XIⅪ iiⅱ ivⅳ viⅵ ixⅸ xiⅺ 10⑩ 11⑪ 12⑫ 13⑬ 14⑭ 15⑮ 16⑯ 17⑰ 18⑱ 19⑲ 20⑳ 1.⒈ 2.⒉ 3.⒊ 4.⒋ 5.⒌ \
    6.⒍ 7.⒎ 8.⒏ 9.⒐ da㍲ AU㍳ oV㍵ pc㍶ pA㎀ nA㎁ mA㎃ kA㎄ KB㎅ MB㎆ GB㎇ pF㎊ nF㎋ mg㎎ kg㎏ Hz㎐ fm㎙ nm㎚ \
    mm㎜ cm㎝ km㎞ Pa㎩ ps㎰ ns㎱ ms㎳ pV㎴ nV㎵ mV㎷ kV㎸ MV㎹ pW㎺ nW㎻ mW㎽ kW㎾ MW㎿ Bq㏃ cc㏄ cd㏅ dB㏈ Gy㏉ \
    ha㏊ HP㏋ in㏌ KK㏍ KM㏎ kt㏏ lm㏐ ln㏑ lx㏓ mb㏔ PH㏗ PR㏚ sr㏛ Sv㏜ Wb㏝ ffﬀ fiﬁ flﬂ stﬆ";

fn lookup(a: char, b: char) -> Option<char> {
    PAIRS.split(' ').find_map(|entry| {
        let mut c = entry.chars();
        (c.next() == Some(a) && c.next() == Some(b)).then(|| c.next())?
    })
}
/// The character that Compose makes from two others, in any order.
pub fn compose(a: char, b: char) -> Option<char> {
    let (x, y) = (a.to_ascii_uppercase(), b.to_ascii_uppercase());
    lookup(a, b)
        .or_else(|| lookup(b, a))
        .or_else(|| lookup(x, y))
        .or_else(|| lookup(y, x))
}
/// The letter on the same key of a Russian and Ukrainian keyboard.
pub fn cyrillic(c: char) -> char {
    const KEYS: &str = " !Э#$%&э()*Ібєю.0123456789ЖжБіЮ,@ФИСВУАПРШОЛДЬТЩЗЙКЫЕГМЦЧНЯхїъ^Є`фисвуапршолдьтщзйкыегмцчняХЇЪ~";
    match c {
        ' '..='~' => KEYS.chars().nth(c as usize - 32).unwrap_or(c),
        _ => c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tables() {
        assert_eq!(compose('n', '~'), Some('ñ'));
        assert_eq!(compose('~', 'N'), Some('Ñ'));
        assert_eq!(compose('c', 'o'), Some('©'));
        assert_eq!(compose('=', 'l'), Some('₤'));
        assert_eq!(compose('q', 'z'), None);
        assert_eq!(cyrillic('q'), 'й');
        assert_eq!(cyrillic('A'), 'Ф');
        assert_eq!(cyrillic('~'), '~');
    }
}
