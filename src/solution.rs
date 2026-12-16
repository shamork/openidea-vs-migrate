use openidea_plugin::{Error, PickItem, Project, host};
use std::collections::HashSet;

pub fn extension(path: &str, ext: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case(ext))
}

fn resolve(directory: &str, member: &str) -> Result<String, Error> {
    let invalid = || Error::Invalid(format!("解决方案项目路径越界或不受支持：{member}"));
    if member.starts_with(['/', '\\'])
        || member.contains(':')
        || member.chars().any(char::is_control)
    {
        return Err(invalid());
    }
    let mut parts: Vec<_> = directory.split('/').filter(|p| !p.is_empty()).collect();
    for part in member.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop().ok_or_else(invalid)?;
            }
            _ => parts.push(part),
        }
    }
    Ok(parts.join("/"))
}

fn members(root: &str, file: &str, source: &str) -> Result<Vec<String>, Error> {
    let file = file.replace('\\', "/");
    let root = root.replace('\\', "/");
    let prefix = format!("{}/", root.trim_end_matches('/'));
    let relative = file.strip_prefix(&prefix).unwrap_or(&file);
    let normalized = resolve("", relative)?;
    let dir = normalized.rsplit_once('/').map_or("", |(d, _)| d);
    let mut paths = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |member: &str| -> Result<(), Error> {
        if extension(member, "csproj") {
            let path = resolve(dir, member)?;
            let key = if root.as_bytes().get(1) == Some(&b':') {
                path.to_lowercase()
            } else {
                path.clone()
            };
            if seen.insert(key) {
                paths.push(path);
            }
        }
        Ok(())
    };
    let source = source.trim_start_matches('\u{feff}');
    if extension(&file, "slnx") {
        let doc = roxmltree::Document::parse(source)
            .map_err(|e| Error::Invalid(format!("解决方案 XML 无效：{e}")))?;
        let solution = doc.root_element();
        if solution.tag_name().name() != "Solution" {
            return Err("不是有效的 .slnx 解决方案".into());
        }
        for project in solution
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "Project")
        {
            add(project.attribute("Path").ok_or("解决方案项目缺少 Path")?)?;
        }
    } else {
        for line in source
            .lines()
            .map(str::trim_start)
            .filter(|s| s.starts_with("Project("))
        {
            // Project("{type}") = "display name", "relative path", "{guid}". Names can contain commas.
            let (_, fields) = line.split_once('=').ok_or("解决方案项目行缺少 =")?;
            let (_, rest) = fields
                .trim_start()
                .strip_prefix('"')
                .and_then(|s| s.split_once('"'))
                .ok_or("无效的解决方案项目名")?;
            let (member, _) = rest
                .trim_start()
                .strip_prefix(',')
                .and_then(|s| s.trim_start().strip_prefix('"'))
                .and_then(|s| s.split_once('"'))
                .ok_or("无效的解决方案项目路径")?;
            add(member)?;
        }
    }
    if paths.is_empty() {
        return Err("解决方案中没有 C# 项目（.csproj）".into());
    }
    Ok(paths)
}

pub fn choose(project: &Project, file: &str, source: &str) -> Result<Vec<String>, Error> {
    let paths = members(&project.root()?, file, source)?;
    let scope = host::pick(
        "迁移范围",
        &[
            PickItem::new("all", &format!("全部 C# 项目（{} 个）", paths.len())),
            PickItem::new("select", "多选项目…"),
        ],
    )?;
    match scope.as_deref() {
        Some("all") => Ok(paths),
        Some("select") => {
            let items = paths
                .iter()
                .map(|path| PickItem::new(path, path))
                .collect::<Vec<_>>();
            let selected = host::pick_many("勾选要迁移的 C# 项目", &items)?.unwrap_or_default();
            let selected: HashSet<_> = selected.into_iter().collect();
            Ok(paths
                .into_iter()
                .filter(|path| selected.contains(path))
                .collect())
        }
        _ => Ok(Vec::new()),
    }
}

#[test]
fn windows_solution_paths() {
    let src = r#"<Solution><Project Path="..\Lib\Demo.CSPROJ"/><Project Path="../lib/Demo.csproj"/></Solution>"#;
    assert_eq!(
        members(r"D:\work", r"D:\work\sln\Test.SLNX", src).unwrap(),
        ["Lib/Demo.CSPROJ"]
    );
}
