mod imports;
mod packages;
mod sdk;
mod solution;

#[cfg(test)]
mod batch_tests;

use openidea_plugin::{
    ContentDiff, Error, Invocation, NotificationLevel, PickItem, Plugin, Project, host,
    register_plugin,
};
use std::ops::Range;

fn rewrite(source: &str, mut edits: Vec<(Range<usize>, String)>) -> Result<String, String> {
    edits.sort_by_key(|(range, _)| (range.start, range.end));
    let mut result = source.to_owned();
    let mut boundary = source.len();
    for (range, replacement) in edits.into_iter().rev() {
        if range.end > boundary || source.get(range.clone()).is_none() {
            return Err("无法合并重叠的项目修改".into());
        }
        boundary = range.start;
        result.replace_range(range, &replacement);
    }
    roxmltree::Document::parse(&result).map_err(|e| format!("迁移后的 XML 无效：{e}"))?;
    Ok(result)
}

fn choose(project: &Project, ctx: &Invocation) -> Result<Option<String>, Error> {
    let mut paths = ctx.selected_paths();
    if paths.len() == 1
        && ["csproj", "sln", "slnx"]
            .iter()
            .any(|ext| solution::extension(&paths[0], ext))
    {
        return Ok(paths.pop());
    }
    let mut files = project.find_files("**/*.csproj", 1000)?;
    files.sort();
    if files.is_empty() {
        return Err("未找到 .csproj，请在项目树中右键选择项目文件".into());
    }
    let items = files
        .iter()
        .map(|f| PickItem::new(f, f))
        .collect::<Vec<_>>();
    host::pick("选择要迁移的 C# 项目", &items)
}

fn saved(project: &Project, path: &str) -> Result<String, Error> {
    let text = String::from_utf8(project.read_bytes(path)?)
        .map_err(|_| Error::Invalid(format!("请先将 {path} 保存为 UTF-8")))?;
    let editor = project.read_file(path)?;
    if !text
        .trim_start_matches('\u{feff}')
        .lines()
        .eq(editor.trim_start_matches('\u{feff}').lines())
    {
        return Err(Error::Invalid(format!("请先保存 {path}")));
    }
    Ok(text)
}

struct Change {
    repairs: sdk::Repairs,
    action: &'static str,
    imports: String,
    removes_team_test: bool,
    path: String,
    source: String,
    converted: String,
    backup: String,
    config: Option<(String, String)>,
}

impl Change {
    fn prepare(project: &Project, path: &str, id: &str) -> Result<Option<Self>, Error> {
        let source = saved(project, path)?;
        let xml = source.trim_start_matches('\u{feff}');
        let doc = roxmltree::Document::parse(xml).map_err(|e| Error::Invalid(e.to_string()))?;
        let root = doc.root_element();
        if root.tag_name().name() != "Project" {
            return Err("不是 MSBuild 项目".into());
        }
        let mut converted = None;
        let mut config = None;
        let sdk_change = id != "migrate-packages" && !root.has_attribute("Sdk");
        let mut package_change = false;
        if sdk_change {
            converted = Some(sdk::convert(xml)?);
        }
        if id != "migrate-sdk" {
            let dir = path.rfind(['/', '\\']).map_or("", |i| &path[..=i]);
            let file = format!("{dir}packages.config");
            let linked = root.descendants().any(|n| {
                n.attribute("Include").is_some_and(|s| {
                    s.rsplit(['/', '\\'])
                        .next()
                        .is_some_and(|v| v.eq_ignore_ascii_case("packages.config"))
                })
            });
            let text = match saved(project, &file) {
                Ok(text) => Some(text),
                Err(Error::NotFound(_)) => None,
                Err(e) => return Err(e),
            };
            if let Some(text) = text {
                let packages = text.trim_start_matches('\u{feff}');
                if linked || !packages::already_migrated(root, packages)? {
                    package_change = true;
                    converted = Some(packages::convert(
                        converted.as_deref().unwrap_or(xml),
                        packages,
                    )?);
                }
                config = Some((file, text));
            } else if linked && id == "migrate-both" {
                return Err(Error::Invalid(format!(
                    "项目声明了 packages.config，但未找到 {file}。请先恢复该文件或单独迁移项目格式。"
                )));
            }
        }
        let mut repairs = sdk::Repairs::default();
        let repair = if id != "migrate-packages"
            && (xml.contains("AllRules.ruleset") || xml.contains("System.Net.Http,"))
        {
            sdk::repair(converted.as_deref().unwrap_or(xml), &mut repairs)?
        } else {
            None
        };
        let repair_only = repair.is_some() && converted.is_none();
        let sdk_updated = sdk_change || repair.is_some();
        let Some(converted) = repair.or(converted) else {
            return Ok(None);
        };
        let suffix = if repair_only { "repair-sdk" } else { id };
        let backup = format!("{path}.{suffix}.bak");
        if project.exists(&backup)? {
            return Err(Error::Invalid(format!("备份已存在，请先移走：{backup}")));
        }
        let imports = imports::notes(root, sdk_change, package_change);
        Ok(Some(Self {
            repairs,
            imports,
            removes_team_test: sdk_change
                && root
                    .children()
                    .any(|n| imports::classify(n) == imports::Import::TeamTest),
            action: if repair_only {
                "修复 SDK 引用与规则集"
            } else if sdk_updated && package_change {
                "SDK + NuGet"
            } else if sdk_change {
                "仅 SDK"
            } else {
                "仅 NuGet"
            },
            path: path.into(),
            source,
            converted,
            backup,
            config,
        }))
    }

    fn check_inputs(&self, project: &Project) -> Result<(), Error> {
        if saved(project, &self.path)? != self.source {
            return Err(Error::Stale);
        }
        if let Some((file, text)) = &self.config
            && saved(project, file)? != *text
        {
            return Err(Error::Stale);
        }
        Ok(())
    }
}

fn backup_names(changes: &[Change], id: &str) -> String {
    let repairs = changes
        .iter()
        .filter(|c| c.backup.ends_with(".repair-sdk.bak"))
        .count();
    if repairs == changes.len() {
        "*.csproj.repair-sdk.bak".into()
    } else if repairs == 0 {
        format!("*.csproj.{id}.bak")
    } else {
        format!("*.csproj.{id}.bak、*.csproj.repair-sdk.bak")
    }
}

fn summary(changes: &[Change], blocked: &[String], unchanged: usize, id: &str) -> String {
    use std::fmt::Write;
    let mut text = format!(
        "🟢 待迁移 {}　⚪ 无需迁移 {unchanged}　🟠 需检查 {}",
        changes.len(),
        blocked.len()
    );
    let mut tests = changes.iter().filter(|c| c.removes_team_test).peekable();
    if tests.peek().is_some() {
        text.push_str("\n\n⚠️ 将删除旧版测试导入 Microsoft.TestTools.targets，可能影响编译或测试发现。写入前备份：");
        for c in tests {
            let _ = write!(text, "\n• {}", c.backup);
        }
    }
    for action in ["SDK + NuGet", "仅 SDK", "仅 NuGet", "修复 SDK 引用与规则集"] {
        let mut files = changes.iter().filter(|c| c.action == action);
        let Some(first) = files.next() else { continue };
        let _ = write!(text, "\n\n{action}\n• {}", first.path);
        for c in files.by_ref().take(2) {
            let _ = write!(text, "\n• {}", c.path);
        }
        let more = files.count();
        if more > 0 {
            let _ = write!(text, "\n另有 {more} 个，详见差异预览");
        }
    }
    if !blocked.is_empty() {
        text.push_str("\n\n⚠️ 需检查，已跳过");
        for reason in blocked.iter().take(2) {
            let _ = write!(text, "\n• {reason}");
        }
        if blocked.len() > 2 {
            let _ = write!(text, "\n另有 {} 个，详见差异预览", blocked.len() - 2);
        }
    }
    let _ = write!(text, "\n\n💾 同目录备份：{}", backup_names(changes, id));
    if changes
        .iter()
        .any(|c| matches!(c.action, "仅 NuGet" | "SDK + NuGet"))
    {
        text.push_str(
            "\n保留 packages.config 和 NuGet.Config。\n请核对包安装脚本、原生库和构建依赖。",
        );
    }
    let _ = write!(
        text,
        "\n\n确定写入 {} 个项目？取消可保留预览。",
        changes.len()
    );
    text
}

fn preview(changes: &[Change], title: &str, skipped: &[String]) -> Result<(), Error> {
    if let [c] = changes
        && skipped.is_empty()
    {
        let diff = ContentDiff {
            left: c.source.trim_start_matches('\u{feff}').to_owned(),
            right: c.converted.clone(),
            left_label: Some(c.path.clone()),
            right_label: Some(if c.imports.is_empty() {
                title.into()
            } else {
                format!("{title} · {}", c.imports)
            }),
            title: Some(format!("迁移预览：{}", c.path)),
        };
        return host::open_diff(&diff, Some("project.csproj"));
    }
    let mut diff = ContentDiff {
        left: String::new(),
        right: String::new(),
        left_label: Some("迁移前".into()),
        right_label: Some(title.into()),
        title: Some(format!("迁移预览：{} 个项目", changes.len())),
    };
    for reason in skipped {
        let line = format!("{reason}\n");
        diff.left.push_str(&line);
        diff.right.push_str(&line);
    }
    for c in changes {
        let mut header = format!("\n===== {} · {} =====\n", c.action, c.path);
        if !c.imports.is_empty() {
            header.push_str(&c.imports);
            header.push('\n');
        }
        let before = c.source.trim_start_matches('\u{feff}');
        if !diff.left.is_empty()
            && (diff.left.len() + header.len() + before.len() > 8 * 1024 * 1024
                || diff.right.len() + header.len() + c.converted.len() > 8 * 1024 * 1024)
        {
            host::open_diff(&diff, Some("migration.txt"))?;
            diff.left.clear();
            diff.right.clear();
        }
        diff.left.push_str(&header);
        diff.left.push_str(before);
        diff.right.push_str(&header);
        diff.right.push_str(&c.converted);
    }
    host::open_diff(&diff, Some("migration.txt"))
}

fn notify_repairs(written: &[Change]) {
    use std::fmt::Write;
    let report = |title: &str, explanation: &str, count: fn(&sdk::Repairs) -> usize| {
        let mut body = String::new();
        for c in written {
            let n = count(&c.repairs);
            if n == 0 {
                continue;
            }
            if body.is_empty() {
                body.push_str(explanation);
            }
            let _ = write!(
                body,
                "\n\n项目：{}（{n} 处）\n原文件备份：{}",
                c.path, c.backup
            );
        }
        if !body.is_empty() {
            host::notify(NotificationLevel::Info, title, &body);
        }
    };
    report(
        "MSB3884 · 已调整规则集加载条件",
        "独立 .NET SDK 不附带 Visual Studio 的 AllRules.ruleset，直接加载可能找不到文件。现在用 dotnet 构建时，仅在项目目录存在该文件或配置了规则集目录时才加载。未加载时不会应用这套规则；如需相同检查，请提供规则集并重新构建。",
        |r| r.rulesets,
    );
    report(
        "MSB3245 · 已调整 System.Net.Http 引用",
        "旧项目指定了 System.Net.Http 2.0.0.0，可能与目标 .NET Framework 提供的程序集版本不匹配。已去掉固定版本，改由目标框架解析 System.Net.Http，未添加 NuGet 包。请重新构建；若仍无法解析，请核对目标框架引用程序集是否已安装或还原。",
        |r| r.http,
    );
}

fn apply(project: &Project, changes: &[Change]) -> Result<(), Error> {
    for c in changes {
        c.check_inputs(project)?;
        if project.exists(&c.backup)? {
            return Err(Error::Stale);
        }
    }
    // Project writes are atomic per file, not per solution. Verify every backup first.
    for c in changes {
        if project.exists(&c.backup)? {
            return Err(Error::Stale);
        }
        project.write_file(&c.backup, &c.source)?;
        if project.read_bytes(&c.backup)? != c.source.as_bytes() {
            return Err(Error::Invalid(format!("备份校验失败：{}", c.backup)));
        }
    }
    for (i, c) in changes.iter().enumerate() {
        if let Err(e) = c
            .check_inputs(project)
            .and_then(|_| project.write_file(&c.path, &c.converted))
        {
            notify_repairs(&changes[..i]);
            let completed = changes[..i]
                .iter()
                .map(|c| c.path.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            return Err(Error::Failed(format!(
                "{} 写入中止：{e}。已写入 {i} 个项目，可从同目录备份恢复：\n{completed}",
                c.path
            )));
        }
    }
    notify_repairs(changes);
    Ok(())
}

#[derive(Default)]
struct Migration;

impl Plugin for Migration {
    fn run_command(
        &mut self,
        id: &str,
        ctx: &Invocation,
        _: Option<&str>,
    ) -> Result<Option<String>, Error> {
        let project = ctx.project().ok_or("请先打开项目")?;
        let title = match id {
            "migrate-sdk" => "迁移 SDK 项目格式",
            "migrate-packages" => "迁移 NuGet 包引用",
            "migrate-both" => "迁移 SDK 项目格式和 NuGet 包引用",
            _ => return Err(Error::NotFound(id.into())),
        };
        let Some(path) = choose(&project, ctx)? else {
            return Ok(None);
        };
        let mut solution_source = None;
        let paths = if solution::extension(&path, "csproj") {
            vec![path.clone()]
        } else {
            let source = saved(&project, &path)?;
            let paths = solution::choose(&project, &path, &source)?;
            solution_source = Some(source);
            paths
        };
        if paths.is_empty() {
            return Ok(None);
        }
        let mut changes = Vec::new();
        let mut unchanged = Vec::new();
        let mut blocked = Vec::new();
        for file in paths {
            match Change::prepare(&project, &file, id) {
                Ok(Some(change)) => changes.push(change),
                Ok(None) => unchanged.push(file),
                Err(e) if solution_source.is_some() => blocked.push(format!("{file}：{e}")),
                Err(e) => return Err(e),
            }
        }
        let skipped = blocked.len() + unchanged.len();
        let mut details = Vec::new();
        if !blocked.is_empty() {
            details.push(format!("🟠 需检查（{}）", blocked.len()));
            details.extend(blocked.iter().map(|reason| format!("• {reason}")));
        }
        if !unchanged.is_empty() {
            let reason = match id {
                "migrate-sdk" => "已使用 SDK 格式",
                "migrate-packages" => "没有 packages.config 或已使用 PackageReference",
                _ => "已使用 SDK 格式且没有待迁移的包",
            };
            details.push(format!("⚪ 无需迁移（{}） · {reason}", unchanged.len()));
            details.extend(unchanged.iter().map(|path| format!("• {path}")));
        }
        if changes.is_empty() {
            host::message(
                if blocked.is_empty() {
                    NotificationLevel::Info
                } else {
                    NotificationLevel::Warning
                },
                "本次未修改任何项目",
                &details.join("\n"),
            )?;
            return Ok(None);
        }
        preview(&changes, title, &details)?;
        let prompt = summary(&changes, &blocked, unchanged.len(), id);
        if !host::confirm(title, &prompt)? {
            return Ok(None);
        }
        if let Some(source) = solution_source
            && saved(&project, &path)? != source
        {
            return Err(Error::Stale);
        }
        apply(&project, &changes)?;
        host::notify(
            NotificationLevel::Info,
            "项目迁移完成",
            &format!(
                "已迁移 {} 个，跳过 {skipped} 个。备份：{}。请还原依赖并重新构建。",
                changes.len(),
                backup_names(&changes, id)
            ),
        );
        Ok(None)
    }
}
register_plugin!(Migration);

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;
    pub(super) const OLD: &str = r#"<Project ToolsVersion="15.0" xmlns="http://schemas.microsoft.com/developer/msbuild/2003"><PropertyGroup><TargetFrameworkVersion>v4.6.2</TargetFrameworkVersion><OutputType>Library</OutputType><AssemblyName>Demo</AssemblyName><OutputPath>bin/</OutputPath></PropertyGroup><ItemGroup><Compile Include="Demo.cs"/><None Include="packages.config"/></ItemGroup><Import Project="$(MSBuildToolsPath)\Microsoft.CSharp.targets" /></Project>"#;
    pub(super) const PKG: &str =
        r#"<packages><package id="Example" version="1.2.3" targetFramework="net462" /></packages>"#;

    #[test]
    fn both_orders_keep_independent_backups_and_feed_settings() {
        for order in [
            ["migrate-sdk", "migrate-packages"],
            ["migrate-packages", "migrate-sdk"],
        ] {
            let h = MockHost::install();
            let ctx = h.invocation();
            let p = ctx.project().unwrap();
            h.add_file("src/Demo.csproj", OLD);
            h.add_file("src/packages.config", PKG);
            h.add_file("src/NuGet.Config", "feed");
            for (step, action) in order.into_iter().enumerate() {
                let before = p.read_file("src/Demo.csproj").unwrap();
                h.answer_next_prompt(Some(&["/project/src/Demo.csproj"]));
                h.answer_next_prompt(Some(&[]));
                Migration.run_command(action, &ctx, None).unwrap();
                let after = p.read_file("src/Demo.csproj").unwrap();
                assert_eq!(
                    after.contains("Microsoft.NET.Sdk"),
                    step == 1 || action == "migrate-sdk"
                );
                assert_eq!(
                    after.contains("<PackageReference "),
                    step == 1 || action == "migrate-packages"
                );
                assert_eq!(
                    before,
                    p.read_file(&format!("src/Demo.csproj.{action}.bak"))
                        .unwrap()
                );
                assert_eq!(p.read_file("src/packages.config").unwrap(), PKG);
                assert_eq!(p.read_file("src/NuGet.Config").unwrap(), "feed");
            }
        }
    }

    #[test]
    fn cancel_and_existing_backup_do_not_write() {
        let h = MockHost::install();
        let ctx = h.invocation();
        let p = ctx.project().unwrap();
        h.add_file("src/Demo.csproj", OLD);
        let backup = "src/Demo.csproj.migrate-sdk.bak";
        h.answer_next_prompt(Some(&["/project/src/Demo.csproj"]));
        Migration.run_command("migrate-sdk", &ctx, None).unwrap();
        assert!(
            h.opened_diffs()[0]
                .0
                .right
                .as_ref()
                .unwrap()
                .contains("net462")
        );
        assert!(!p.exists(backup).unwrap());
        h.add_file(backup, "original");
        h.answer_next_prompt(Some(&["/project/src/Demo.csproj"]));
        assert!(Migration.run_command("migrate-sdk", &ctx, None).is_err());
        assert_eq!(p.read_file(backup).unwrap(), "original");
        assert_eq!(p.read_file("src/Demo.csproj").unwrap(), OLD);
    }
}
