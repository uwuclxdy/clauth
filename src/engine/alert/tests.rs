use super::words_of;

/// Protects the person's computer: a profile's name is a text that somebody typed, and whatever is
/// in it stays one argument of the person's own program. What 0.20 ran is run as before.
#[test]
fn a_sentence_is_one_argument_of_the_command() {
    let say = "alert: a'b\" $(id) `id`; %s \\ | & > x 5h at 95.5%";
    // The command, and its words, between which a `|` stands. SAY is the sentence.
    let table = [
        ("notify-send %s", Some("notify-send|SAY")),
        (
            "'my program' --title \"clauth: %s\" -x",
            Some("my program|--title|clauth: SAY|-x"),
        ),
        ("say  hello\t# not %s", Some("say|hello")),
        (
            r#"a\ b "c \" \$d \e" 'f\g' "" h#i"#,
            Some(r#"a b|c " $d \e|f\g||h#i"#),
        ),
        ("a\\\nb", Some("ab")),
        ("a 'b", None),
        ("a \"b", None),
        ("a \\", None),
    ];
    for (command, want) in table {
        let want = want.map(|words| words.split('|').map(|word| word.replace("SAY", say)));
        let want: Option<Vec<String>> = want.map(Iterator::collect);
        assert_eq!(words_of(command, say), want, "{command:?}");
    }
}
