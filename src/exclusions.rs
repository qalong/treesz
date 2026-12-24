use std::path::Path;

#[derive(Default)]
pub struct Rules {
    names: Vec<String>,
    directories: Vec<String>,
    suffixes: Vec<String>,
}

impl Rules {
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.contains(['\n', '\r', '\0']) {
            return Err("请在一行内用分号分隔排除规则。".into());
        }
        let mut rules = Self::default();
        for token in text
            .split([';', '；'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let (list, name) = if let Some(dir) = token.strip_suffix(['/', '\\']) {
                (&mut rules.directories, dir)
            } else if token.starts_with("*.") {
                (&mut rules.suffixes, &token[1..])
            } else {
                (&mut rules.names, token)
            };
            if matches!(name, "" | "." | "..") || name.contains(['*', '?', '/', '\\']) {
                return Err(format!(
                    "不支持“{token}”。请输入名称、目录名/ 或 *.扩展名。"
                ));
            }
            list.push(name.to_owned());
        }
        Ok(rules)
    }

    pub fn matches(&self, path: &Path, directory: bool) -> bool {
        if self.names.is_empty() && self.directories.is_empty() && self.suffixes.is_empty() {
            return false;
        }
        let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
            return false;
        };
        let equal = |a: &str, b: &str| {
            if cfg!(windows) {
                a.eq_ignore_ascii_case(b)
            } else {
                a == b
            }
        };
        self.names.iter().any(|rule| equal(name, rule))
            || if directory {
                self.directories.iter().any(|rule| equal(name, rule))
            } else {
                self.suffixes.iter().any(|rule| {
                    name.get(name.len().saturating_sub(rule.len())..)
                        .is_some_and(|end| equal(end, rule))
                })
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_directories_files_and_exact_names() {
        let rules = Rules::parse(" .git/ ; 缓存/；*.tar.gz;notes.txt; ").unwrap();
        assert!(rules.matches(Path::new("a/.git"), true));
        assert!(!rules.matches(Path::new(".git"), false));
        assert!(rules.matches(Path::new("缓存"), true));
        assert!(rules.matches(Path::new("资料.tar.gz"), false));
        assert!(!rules.matches(Path::new("a.tar.gz"), true));
        assert!(rules.matches(Path::new("a/notes.txt"), false));
        assert!(!rules.matches(Path::new("my-notes.txt"), false));
        assert_eq!(rules.matches(Path::new("NOTES.TXT"), false), cfg!(windows));
        for bad in ["*", "*/", "a/b", "../", "foo*bar", "*."] {
            assert!(Rules::parse(bad).is_err());
        }
    }
}
