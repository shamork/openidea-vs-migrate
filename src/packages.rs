use roxmltree::{Document, Node};
use std::fmt::Write;

struct Package<'a> {
    id: &'a str,
    version: &'a str,
    folder: String,
    development: bool,
}

fn valid_id(id: &str) -> bool {
    id.len() <= 100
        && id.split(['.', '-']).all(|part| {
            !part.is_empty() && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        })
}

fn valid_version(version: &str) -> bool {
    let labels = |s: &str| {
        s.split('.').all(|part| {
            !part.is_empty() && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
    };
    let (base, build) = version.split_once('+').unwrap_or((version, "0"));
    let (numbers, pre) = base.split_once('-').unwrap_or((base, "0"));
    labels(pre)
        && labels(build)
        && numbers.split('.').enumerate().all(|(i, n)| {
            i < 4 && n.bytes().all(|c| c.is_ascii_digit()) && n.parse::<i32>().is_ok()
        })
}

fn whitespace(node: Node<'_, '_>) -> bool {
    node.is_comment() || (node.is_text() && node.text().unwrap_or_default().trim().is_empty())
}

fn read_packages<'a>(root: Node<'a, '_>) -> Result<Vec<Package<'a>>, String> {
    if root.tag_name().name() != "packages" || root.attributes().len() != 0 {
        return Err("请选择标准的 packages.config 文件，而非 NuGet.Config。".into());
    }
    let mut packages: Vec<Package> = Vec::new();
    for node in root.children().filter(|n| !whitespace(*n)) {
        if node.tag_name().name() != "package" || !node.children().all(whitespace) {
            return Err("packages.config 含有无法迁移的自定义内容。".into());
        }
        let id = node
            .attribute("id")
            .filter(|s| valid_id(s))
            .ok_or("packages.config 中的包 ID 缺失或无效。")?;
        let version = node
            .attribute("version")
            .filter(|s| valid_version(s))
            .ok_or_else(|| format!("包 {id} 缺少有效的固定版本。"))?;
        let folder = format!("{id}.{version}");
        if packages
            .iter()
            .any(|p| p.id.eq_ignore_ascii_case(id) || p.folder.eq_ignore_ascii_case(&folder))
        {
            return Err(format!(
                "packages.config 中的包 {id} 与其他条目重复或目录冲突。"
            ));
        }
        let mut development = false;
        for attr in node.attributes() {
            match attr.name() {
                "id" | "version" | "targetFramework" => {}
                "developmentDependency" if attr.value().eq_ignore_ascii_case("true") => {
                    development = true;
                }
                "developmentDependency" | "requireReinstallation"
                    if attr.value().eq_ignore_ascii_case("false") => {}
                _ => return Err(format!("包 {id} 的 {} 属性需要手动处理。", attr.name())),
            }
        }
        packages.push(Package {
            id,
            version,
            folder,
            development,
        });
    }
    if packages.is_empty() {
        return Err("packages.config 中没有可迁移的包。".into());
    }
    Ok(packages)
}

fn is_config(path: &str) -> bool {
    let mut path = path.trim();
    while let Some(rest) = path.strip_prefix("./").or_else(|| path.strip_prefix(".\\")) {
        path = rest;
    }
    path.eq_ignore_ascii_case("packages.config")
}

fn package_path(value: &str, hint: bool) -> Option<(&str, impl Iterator<Item = &str>)> {
    let mut parts = value.trim().split(['/', '\\']);
    parts.find(|part| {
        if hint {
            part.eq_ignore_ascii_case("packages")
                || part.eq_ignore_ascii_case("$(SolutionDir)packages")
        } else {
            part.rsplit([')', ' ', '\'', '"', ';'])
                .next()
                .unwrap()
                .eq_ignore_ascii_case("packages")
        }
    })?;
    Some((parts.next()?, parts))
}

fn in_group(node: Node<'_, '_>, group: &str) -> bool {
    node.parent_element().is_some_and(|parent| {
        parent.tag_name().name() == group
            && parent.attribute("Condition").is_none()
            && parent.parent_element() == Some(node.document().root_element())
    })
}

fn simple_item(node: Node<'_, '_>, reference: bool) -> bool {
    if !in_group(node, "ItemGroup") || node.attributes().len() != 1 {
        return false;
    }
    let mut hints = 0;
    for child in node.children().filter(|n| !whitespace(*n)) {
        if !child.is_element()
            || child.attributes().len() != 0
            || !child.children().all(|n| n.is_text())
        {
            return false;
        }
        let value = child.text().unwrap_or_default().trim();
        match (reference, child.tag_name().name()) {
            (true, "HintPath") => hints += 1,
            (true, "Private") if value.eq_ignore_ascii_case("true") => {}
            (true, "SpecificVersion") if value.eq_ignore_ascii_case("false") => {}
            (false, "SubType") if value == "Designer" => {}
            _ => return false,
        }
    }
    !reference
        || (hints == 1
            && node
                .attribute("Include")
                .is_some_and(|s| !s.is_empty() && !s.contains([';', '*', '?', '$', '@', '%'])))
}

fn check_hint<'a>(hint: &str, mut path: impl Iterator<Item = &'a str>) -> bool {
    let Some(kind) = path.next() else {
        return false;
    };
    if !kind.eq_ignore_ascii_case("lib") && !kind.eq_ignore_ascii_case("ref") {
        return false;
    }
    let Some(first) = path.next() else {
        return false;
    };
    let name = path.next().unwrap_or(first);
    path.next().is_none()
        && !matches!(first, "" | "." | "..")
        && !hint
            .strip_prefix("$(SolutionDir)")
            .unwrap_or(hint)
            .contains([';', '*', '?', '%', '@', '$'])
        && name
            .rsplit_once('.')
            .is_some_and(|(stem, ext)| !stem.is_empty() && ext.eq_ignore_ascii_case("dll"))
}

fn restore_import(node: Node<'_, '_>) -> bool {
    crate::imports::classify(node) == crate::imports::Import::NuGetRestore
}

// A prior migration leaves packages.config on disk for rollback.
pub(super) fn already_migrated(root: Node<'_, '_>, config: &str) -> Result<bool, String> {
    if !root.descendants().any(|n| {
        n.tag_name().name() == "RestoreProjectStyle"
            && n.text()
                .is_some_and(|s| s.trim().eq_ignore_ascii_case("PackageReference"))
    }) {
        return Ok(false);
    }
    let doc = Document::parse(config).map_err(|e| format!("无法解析 packages.config：{e}"))?;
    let entries = read_packages(doc.root_element())?;
    Ok(entries.iter().all(|p| {
        let version = format!("[{}]", p.version);
        root.descendants().any(|n| {
            n.tag_name().name() == "PackageReference"
                && in_group(n, "ItemGroup")
                && !n.has_attribute("Condition")
                && n.attribute("Include")
                    .is_some_and(|id| id.eq_ignore_ascii_case(p.id))
                && n.attribute("Version") == Some(version.as_str())
                && (!p.development || n.attribute("PrivateAssets") == Some("all"))
        })
    }))
}

pub fn convert(source: &str, packages: &str) -> Result<String, String> {
    let config = Document::parse(packages).map_err(|e| format!("无法解析 packages.config：{e}"))?;
    let packages = read_packages(config.root_element())?;
    let project = Document::parse(source).map_err(|e| format!("无法解析项目文件：{e}"))?;
    let root = project.root_element();
    if root.tag_name().name() != "Project" || root.attribute("Condition").is_some() {
        return Err("请选择有效的 MSBuild 项目文件。".into());
    }
    let mut edits = Vec::new();
    let mut has_style = false;
    let legacy_restore = root.children().any(restore_import);
    for node in root.descendants().filter(Node::is_element) {
        let tag = node.tag_name().name();
        let text = node.text().unwrap_or_default().trim();
        match tag {
            "RestoreProjectStyle" => {
                if has_style
                    || !in_group(node, "PropertyGroup")
                    || node.attributes().len() != 0
                    || !node.children().all(|n| n.is_text())
                    || !text.eq_ignore_ascii_case("PackageReference")
                {
                    return Err("RestoreProjectStyle 冲突，请先检查 NuGet 还原方式。".into());
                }
                has_style = true;
            }
            "Import" if restore_import(node) => {
                edits.push((node.range(), String::new()));
                continue;
            }
            "RestorePackages"
                if legacy_restore
                    && text.eq_ignore_ascii_case("true")
                    && in_group(node, "PropertyGroup")
                    && node.attributes().len() == 0
                    && node.children().all(|n| n.is_text()) =>
            {
                edits.push((node.range(), String::new()));
                continue;
            }
            "ManagePackageVersionsCentrally" | "RestorePackages"
                if !text.eq_ignore_ascii_case("false") =>
            {
                return Err(format!("项目启用了 {tag}，请先手动检查 NuGet 配置。"));
            }
            "PackageReference" | "PackageVersion" | "GlobalPackageReference" => {
                let value = node
                    .attribute("Include")
                    .or_else(|| node.attribute("Update"))
                    .or_else(|| node.attribute("Remove"))
                    .unwrap_or_default();
                if !valid_id(value) || packages.iter().any(|p| p.id.eq_ignore_ascii_case(value)) {
                    return Err(format!("项目已有冲突或动态的 {tag}：{value}。"));
                }
            }
            "Target"
                if node.attribute("Name").is_some_and(|name| {
                    name.eq_ignore_ascii_case("EnsureNuGetPackageBuildImports")
                }) =>
            {
                return Err(
                    "项目含有 EnsureNuGetPackageBuildImports，请手动检查包的构建依赖。".into(),
                );
            }
            _ => {}
        }

        let mut remove = None;
        for attr in node.attributes() {
            if matches!(attr.name(), "Include" | "Update" | "Remove")
                && attr.value().split(';').any(is_config)
            {
                if !matches!(tag, "None" | "Content")
                    || !is_config(attr.value())
                    || !simple_item(node, false)
                {
                    return Err("packages.config 项含有条件或自定义元数据，请手动处理。".into());
                }
                remove = Some(node);
            }
        }

        for value in node.attributes().map(|a| a.value()).chain(
            node.children()
                .filter(Node::is_text)
                .filter_map(|n| n.text()),
        ) {
            if tag == "Import"
                && value
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap()
                    .eq_ignore_ascii_case("NuGet.targets")
            {
                return Err("项目导入了旧版 NuGet.targets，请手动检查还原方式。".into());
            }
            let Some((folder, path)) = package_path(value, tag == "HintPath") else {
                continue;
            };
            if tag == "Import" || node.ancestors().any(|n| n.tag_name().name() == "Target") {
                return Err("项目含有 packages 目录下的自定义构建依赖，请手动处理。".into());
            }
            if !packages
                .iter()
                .any(|p| p.folder.eq_ignore_ascii_case(folder))
            {
                if packages.iter().any(|p| {
                    folder
                        .get(..p.id.len())
                        .is_some_and(|id| id.eq_ignore_ascii_case(p.id))
                        && folder[p.id.len()..]
                            .strip_prefix('.')
                            .is_some_and(valid_version)
                }) {
                    return Err(format!("包目录 {folder} 与 packages.config 版本不一致。"));
                }
                continue;
            }
            let item = node.parent().unwrap();
            if tag != "HintPath"
                || item.tag_name().name() != "Reference"
                || !simple_item(item, true)
                || !check_hint(value.trim(), path)
            {
                return Err(format!(
                    "包 {folder} 含有条件、特殊元数据或自定义路径，请手动处理。"
                ));
            }
            remove = Some(item);
        }
        if let Some(item) = remove {
            let comments = item
                .children()
                .filter(Node::is_comment)
                .map(|c| &source[c.range()])
                .collect();
            edits.push((item.range(), comments));
        }
    }

    // Keep packages.config for rollback, but make NuGet select PackageReference on restore.
    let xml = &source[root.range()];
    let name = xml[1..]
        .split([' ', '\n', '\r', '\t', '/', '>'])
        .next()
        .unwrap();
    let prefix = name.strip_suffix("Project").unwrap();
    let nl = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let indent = root
        .first_element_child()
        .and_then(|child| source[..child.range().start].rsplit_once('\n'))
        .map(|(_, indent)| indent)
        .filter(|s| !s.is_empty() && s.trim().is_empty())
        .unwrap_or("  ");
    let mut group = String::new();
    if !has_style {
        write!(group, "{nl}{indent}<{prefix}PropertyGroup>{nl}{indent}{indent}<{prefix}RestoreProjectStyle>PackageReference</{prefix}RestoreProjectStyle>{nl}{indent}</{prefix}PropertyGroup>").unwrap();
    }
    write!(group, "{nl}{indent}<{prefix}ItemGroup>").unwrap();
    for p in packages {
        let private = if p.development {
            " PrivateAssets=\"all\""
        } else {
            ""
        };
        write!(group, "{nl}{indent}{indent}<{prefix}PackageReference Include=\"{}\" Version=\"[{}]\"{private} />", p.id, p.version).unwrap();
    }
    write!(group, "{nl}{indent}</{prefix}ItemGroup>").unwrap();
    let end = root.range().end;
    if xml.ends_with("/>") {
        edits.push((end - 2..end, format!(">{group}{nl}</{name}>")));
    } else {
        let start = root
            .first_child()
            .map(|c| c.range().start)
            .unwrap_or_else(|| root.range().start + xml.rfind("</").unwrap());
        if !source[start..].starts_with(['\r', '\n']) {
            group.push_str(nl);
        }
        edits.push((start..start, group));
    }
    crate::rewrite(source, edits)
}

#[cfg(test)]
mod tests {
    use super::convert;

    const CONFIG: &str =
        r#"<packages><package id="Demo" version="1.0" targetFramework="net48" /></packages>"#;

    #[test]
    fn migrates_only_matching_legacy_items() {
        let source = r#"<?xml version="1.0"?>
<Project ToolsVersion="15.0" xmlns="http://schemas.microsoft.com/developer/msbuild/2003">
  <!-- 依赖 -->
  <ItemGroup>
    <Reference Include="Lib, Version=1.0.0.0">
      <HintPath>..\Packages\DEMO.1.0\lib\net48\Lib.dll</HintPath>
      <Private>True</Private>
    </Reference>
    <None Include=".\Packages.config" />
    <None Include="sub/packages.config" />
    <Reference Include="System" />
    <Reference Include="Local"><HintPath>vendor/Demo.1.0/lib/Local.dll</HintPath></Reference>
    <Reference Include="Manual"><HintPath>my packages/Demo.1.0/lib/Manual.dll</HintPath></Reference>
    <Reference Include="Extra"><HintPath>../packages/Demo.Extra.1.0/lib/Extra.dll</HintPath></Reference>
  </ItemGroup>
  <Import Project="$(MSBuildToolsPath)\Microsoft.CSharp.targets" />
</Project>"#.replace('\n', "\r\n");
        let output = convert(&source, CONFIG).unwrap();
        for kept in [
            r#"<Project ToolsVersion="15.0" xmlns="http://schemas.microsoft.com/developer/msbuild/2003">"#,
            "<!-- 依赖 -->",
            r#"<PackageReference Include="Demo" Version="[1.0]" />"#,
            "sub/packages.config",
            r#"<Reference Include="System" />"#,
            "vendor/Demo.1.0/lib/Local.dll",
            "my packages/Demo.1.0/lib/Manual.dll",
            "../packages/Demo.Extra.1.0/lib/Extra.dll",
            r#"<Import Project="$(MSBuildToolsPath)\Microsoft.CSharp.targets" />"#,
        ] {
            assert!(output.contains(kept), "{kept}: {output}");
        }
        assert!(!output.contains("Lib.dll") && !output.contains("Packages.config"));
        assert!(!output.replace("\r\n", "").contains('\n'));
    }

    #[test]
    fn adds_pinned_sdk_dependencies_without_changing_other_references() {
        let config = r#"<packages>
          <package id="Demo" version="1.0" />
          <package id="Code.Gen" version="2.0.1-beta.2" developmentDependency="true" />
        </packages>"#;
        let source = r#"<Project Sdk="Microsoft.NET.Sdk"><ItemGroup><PackageReference Include="Other" Version="5" /></ItemGroup></Project>"#;
        let output = convert(source, config).unwrap();
        assert!(output.starts_with(r#"<Project Sdk="Microsoft.NET.Sdk">"#));
        assert_eq!(
            output
                .matches("<RestoreProjectStyle>PackageReference</RestoreProjectStyle>")
                .count(),
            1
        );
        assert!(output.contains(r#"<PackageReference Include="Other" Version="5" />"#));
        assert!(output.contains(r#"<PackageReference Include="Demo" Version="[1.0]" />"#));
        assert!(output.contains(r#"<PackageReference Include="Code.Gen" Version="[2.0.1-beta.2]" PrivateAssets="all" />"#));
        assert!(convert(&output, config).is_err());
    }

    #[test]
    fn preserves_explicit_restore_style_and_rejects_conflicting_restore() {
        let source = "<Project><PropertyGroup><RestoreProjectStyle>PackageReference</RestoreProjectStyle></PropertyGroup></Project>";
        assert_eq!(
            convert(source, CONFIG)
                .unwrap()
                .matches("<RestoreProjectStyle>")
                .count(),
            1
        );
        assert!(
            convert(
                &source.replace("PackageReference", "PackagesConfig"),
                CONFIG
            )
            .is_err()
        );
    }

    #[test]
    fn expands_empty_project_with_its_namespace() {
        let output = convert(
            r#"<m:Project xmlns:m="urn:msbuild" Sdk="Microsoft.NET.Sdk" />"#,
            CONFIG,
        )
        .unwrap();
        let doc = roxmltree::Document::parse(&output).unwrap();
        let group = doc
            .root_element()
            .children()
            .find(|n| n.has_tag_name(("urn:msbuild", "ItemGroup")))
            .unwrap();
        assert!(
            doc.descendants()
                .any(|n| n.has_tag_name(("urn:msbuild", "RestoreProjectStyle"))
                    && n.text() == Some("PackageReference"))
        );
        assert!(
            group
                .first_element_child()
                .unwrap()
                .has_tag_name(("urn:msbuild", "PackageReference"))
        );
    }

    #[test]
    fn rejects_ambiguous_config_and_unsupported_constraints() {
        for config in [
            "<packages/>",
            "<configuration/>",
            "<packages><package id='A'/></packages>",
            "<packages><package id='A' version='1.*'/></packages>",
            "<packages><package id='A' version='$(Version)'/></packages>",
            "<packages><package id='A;B' version='1'/></packages>",
            "<packages><package id='A' version='1' allowedVersions='[1,2)'/></packages>",
            "<packages><package id='A' version='1' requireReinstallation='true'/></packages>",
            "<packages><package id='A' version='1'/><package id='a' version='2'/></packages>",
            "<packages><package id='A' version='1.2.3'/><package id='A.1' version='2.3'/></packages>",
            "<packages><package id='A' version='1'><unknown/></package></packages>",
        ] {
            assert!(convert("<Project />", config).is_err(), "{config}");
        }
    }

    #[test]
    fn rejects_overlaps_conditions_and_custom_package_build_steps() {
        for body in [
            "<ItemGroup><PackageReference Include='demo' Version='2' /></ItemGroup>",
            "<ItemGroup><PackageReference Update='Demo' Version='2' /></ItemGroup>",
            "<ItemGroup Condition='x'><Content Include='packages.config'/></ItemGroup>",
            "<ItemGroup><None Include='packages.config'><CopyToOutputDirectory>Always</CopyToOutputDirectory></None></ItemGroup>",
            "<ItemGroup><Reference Include='Demo' Condition='x'><HintPath>../packages/Demo.1.0/lib/Demo.dll</HintPath></Reference></ItemGroup>",
            "<ItemGroup><Reference Include='Demo'><HintPath>../packages/Demo.1.0/lib/Demo.dll</HintPath><Aliases>X</Aliases></Reference></ItemGroup>",
            "<ItemGroup><Reference Include='Demo'><HintPath>../packages/Demo.1.0/../custom.dll</HintPath></Reference></ItemGroup>",
            "<ItemGroup><Analyzer Include='../packages/Demo.1.0/analyzers/Demo.dll'/></ItemGroup>",
            "<Import Project='$(SolutionDir)packages/Demo.1.0/build/Demo.targets'/>",
            "<Target Name='EnsureNuGetPackageBuildImports'/>",
            "<PropertyGroup><ManagePackageVersionsCentrally>true</ManagePackageVersionsCentrally></PropertyGroup>",
        ] {
            assert!(
                convert(&format!("<Project>{body}</Project>"), CONFIG).is_err(),
                "{body}"
            );
        }
    }
}
