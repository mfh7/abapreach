//! The SAP language keys shared by dump short texts and message classes.

/// The SAP language key of an ISO language code: the one-character key `SNAPT` and `T100A` hold.
pub fn sap_language(iso: &str) -> Option<char> {
    const KEYS: [(&str, char); 22] = [
        ("EN", 'E'),
        ("DE", 'D'),
        ("FR", 'F'),
        ("ES", 'S'),
        ("IT", 'I'),
        ("PT", 'P'),
        ("NL", 'N'),
        ("JA", 'J'),
        ("RU", 'R'),
        ("ZH", '1'),
        ("PL", 'L'),
        ("DA", 'K'),
        ("FI", 'U'),
        ("SV", 'V'),
        ("NO", 'O'),
        ("TR", 'T'),
        ("KO", '3'),
        ("CS", 'C'),
        ("HU", 'H'),
        ("EL", 'G'),
        ("HE", 'B'),
        ("AR", 'A'),
    ];

    KEYS.iter()
        .find(|(code, _)| code.eq_ignore_ascii_case(iso.trim()))
        .map(|(_, key)| *key)
}
