//! `.res` resource manifests: one game-relative path per line, `//` comments.
//! The engine uses them to tell clients which extra files a map needs.

pub fn parse(text: &str) -> Vec<String> {
    text.lines()
        .map(|l| l.split("//").next().unwrap_or("").trim())
        .filter(|l| !l.is_empty())
        .map(|l| l.replace('\\', "/"))
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_lines_and_comments() {
        assert_eq!(super::parse("// hdr\r\nsound/misc/a.wav\n\n  maps\\x.res // c\n"), ["sound/misc/a.wav", "maps/x.res"]);
    }
}
