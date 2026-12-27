use std::ffi::OsStr;
use std::fs;
use std::path::Path;

#[test]
fn every_polkit_message_names_the_command() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../polkit");
    let mut policies = 0;
    for entry in fs::read_dir(&dir).expect("polkit folder") {
        let path = entry.expect("dir entry").path();
        if path.extension() != Some(OsStr::new("policy")) {
            continue;
        }
        policies += 1;
        let xml = fs::read_to_string(&path).expect("policy file");
        let messages: Vec<&str> = xml.lines().filter(|l| l.contains("<message")).collect();
        assert!(!messages.is_empty(), "{}", path.display());
        for m in messages {
            assert!(
                m.trim_end().ends_with(": $(command_line)</message>"),
                "{}: {m}",
                path.display()
            );
        }
    }
    assert_eq!(policies, 3);
}
