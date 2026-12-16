use roxmltree::{Document, Node};
use std::fmt::Write;

const CSHARP: &str = "{FAE04EC0-301F-11D3-BF4B-00C04F79EFBC}";
const WPF: &str = "{60DC8134-EBA5-43B8-BCC9-BB4BC16C2548}";

fn framework(version: &str) -> Result<String, String> {
    let version = version.strip_prefix(['v', 'V']).unwrap_or(version);
    match version {
        "2.0" | "3.0" | "3.5" | "4.0" | "4.5" | "4.5.1" | "4.5.2" | "4.6" | "4.6.1" | "4.6.2"
        | "4.7" | "4.7.1" | "4.7.2" | "4.8" | "4.8.1" => {
            Ok(format!("net{}", version.replace('.', "")))
        }
        _ => Err(format!("无法确定 .NET Framework 目标版本：{version}")),
    }
}

use crate::imports::{Import, classify};

fn remove_line(source: &str, node: Node<'_, '_>) -> std::ops::Range<usize> {
    let range = node.range();
    let start = source[..range.start].rfind('\n').map_or(0, |i| i + 1);
    if source[start..range.start].trim().is_empty()
        && let Some((rest, _)) = source[range.end..].split_once('\n')
        && rest.trim().is_empty()
    {
        return start..range.end + rest.len() + 1;
    }
    range
}

pub fn convert(source: &str) -> Result<String, String> {
    let doc = Document::parse(source).map_err(|e| format!("项目 XML 无效：{e}"))?;
    let root = doc.root_element();
    if root.tag_name().name() != "Project" {
        return Err("根元素不是 MSBuild Project".into());
    }
    if root.has_attribute("Sdk") {
        return Err("项目已使用 SDK 格式".into());
    }
    let team_test = root.children().any(|n| classify(n) == Import::TeamTest);
    if root
        .attributes()
        .any(|a| !matches!(a.name(), "ToolsVersion" | "DefaultTargets"))
        || root
            .attribute("DefaultTargets")
            .is_some_and(|v| !v.trim().eq_ignore_ascii_case("Build"))
        || root.namespaces().any(|ns| {
            ns.name().is_some() || ns.uri() != "http://schemas.microsoft.com/developer/msbuild/2003"
        })
    {
        return Err("存在自定义项目属性、默认目标或命名空间，无法安全迁移".into());
    }

    let mut edits = Vec::new();
    let mut target = None;
    let mut forms = false;
    let mut wpf = false;
    for group in root.children().filter(Node::is_element) {
        match group.tag_name().name() {
            "Import" => match classify(group) {
                Import::CommonProps | Import::CSharpTargets | Import::TeamTest => {
                    edits.push((remove_line(source, group), String::new()));
                }
                // NuGet cleanup belongs to package conversion, not SDK conversion.
                Import::NuGetRestore => {}
                Import::Custom => {
                    return Err(format!(
                        "不支持的自定义 Import：{}，请先检查构建依赖",
                        group.attribute("Project").unwrap_or("缺少 Project 属性")
                    ));
                }
            },
            "PropertyGroup" => {
                for prop in group.children().filter(Node::is_element) {
                    let name = prop.tag_name().name();
                    let value = prop.text().unwrap_or("").trim();
                    let key = name.to_ascii_lowercase();
                    match key.as_str() {
                        "targetframeworkversion"
                        | "projecttypeguids"
                        | "targetframeworkprofile"
                        | "targetframeworkidentifier"
                        | "outputtype" => {}
                        "targetframework"
                        | "targetframeworks"
                        | "targetframeworkmoniker"
                        | "enabledefaultitems"
                        | "generateassemblyinfo"
                        | "appendtargetframeworktooutputpath"
                        | "usewpf"
                        | "usewindowsforms"
                        | "disablewinexeoutputinference" => {
                            return Err(format!("已存在 SDK 属性 {name}，无法自动合并"));
                        }
                        "prebuildevent" | "postbuildevent"
                            if prop.children().all(|n| {
                                n.is_comment()
                                    || (n.is_text() && n.text().unwrap_or("").trim().is_empty())
                            }) =>
                        {
                            continue;
                        }
                        "prebuildevent" | "postbuildevent" => {
                            return Err(format!("存在自定义构建事件 {name}"));
                        }
                        key if key.ends_with("dependson") => {
                            return Err(format!("存在自定义构建依赖 {name}"));
                        }
                        _ => continue,
                    }
                    if group.has_attribute("Condition")
                        || prop.attributes().next().is_some()
                        || prop.children().any(|n| !n.is_text())
                    {
                        return Err(format!("属性 {name} 有条件或复杂内容，无法安全迁移"));
                    }
                    match key.as_str() {
                        "targetframeworkversion" => {
                            if target.is_some() {
                                return Err(
                                    "存在多个 TargetFrameworkVersion，无法确定目标框架".into()
                                );
                            }
                            target = Some((prop, framework(value)?));
                        }
                        "projecttypeguids" => {
                            for guid in value.split(';').map(str::trim).filter(|s| !s.is_empty()) {
                                if guid.eq_ignore_ascii_case(WPF) {
                                    wpf = true;
                                } else if guid
                                    .eq_ignore_ascii_case("{3AC096D0-A1C2-E12C-1390-A8335801FDAB}")
                                {
                                    if !team_test {
                                        return Err("旧版 MSTest：未识别到标准 TeamTest 导入，请检查测试构建依赖".into());
                                    }
                                } else if !guid.eq_ignore_ascii_case(CSHARP) {
                                    return Err(format!("不支持此项目类型：{guid}"));
                                }
                            }
                            edits.push((remove_line(source, prop), String::new()));
                        }
                        "targetframeworkprofile" if !value.is_empty() => {
                            return Err(format!("不支持目标框架配置：{value}"));
                        }
                        "targetframeworkidentifier"
                            if !value.eq_ignore_ascii_case(".NETFramework") =>
                        {
                            return Err(format!("不支持目标框架：{value}"));
                        }
                        "outputtype"
                            if !["Library", "Exe", "WinExe"]
                                .iter()
                                .any(|t| value.eq_ignore_ascii_case(t)) =>
                        {
                            return Err(format!("不支持输出类型：{value}"));
                        }
                        _ => {}
                    }
                }
            }
            "ItemGroup" => {
                for item in group.children().filter(Node::is_element) {
                    match item.tag_name().name() {
                        "Page" | "ApplicationDefinition" => wpf = true,
                        "Reference" => {
                            let include = item.attribute("Include").unwrap_or("");
                            let assembly = include.split(',').next().unwrap_or("").trim();
                            forms |= assembly.eq_ignore_ascii_case("System.Windows.Forms");
                            wpf |= assembly.eq_ignore_ascii_case("PresentationFramework");
                        }
                        _ => {}
                    }
                }
            }
            // Keep the legacy MSTest and Coded UI conditional references verbatim.
            "Choose"
                if team_test
                    && group.descendants().filter(Node::is_element).all(|n| {
                        matches!(
                            n.tag_name().name(),
                            "Choose" | "When" | "Otherwise" | "ItemGroup" | "Reference" | "Private"
                        )
                    }) => {}
            "ProjectExtensions" => {}
            name => return Err(format!("存在自定义构建逻辑或不支持的项目元素：{name}")),
        }
    }

    let (prop, tfm) = target.ok_or("缺少明确的 TargetFrameworkVersion")?;
    let start = root.range().start;
    let end = root.first_child().unwrap().range().start;
    edits.push((start..end, r#"<Project Sdk="Microsoft.NET.Sdk">"#.into()));

    let newline = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let prefix = source[..prop.range().start]
        .rsplit('\n')
        .next()
        .unwrap_or("");
    let indent = if prefix.trim().is_empty() {
        prefix
    } else {
        "    "
    };
    let mut properties = format!("<TargetFramework>{tfm}</TargetFramework>");
    // Explicit items and legacy output paths must remain authoritative.
    for (name, value, enabled) in [
        ("EnableDefaultItems", "false", true),
        ("GenerateAssemblyInfo", "false", true),
        ("AppendTargetFrameworkToOutputPath", "false", true),
        ("UseWindowsForms", "true", forms),
        ("UseWPF", "true", wpf),
        ("DisableWinExeOutputInference", "true", forms || wpf),
    ] {
        if enabled {
            write!(properties, "{newline}{indent}<{name}>{value}</{name}>").unwrap();
        }
    }
    edits.push((prop.range(), properties));
    crate::rewrite(source, edits)
}

#[derive(Default)]
pub(super) struct Repairs {
    pub rulesets: usize,
    pub http: usize,
}

// Keep VS rule discovery and project-local copies; the standalone SDK ships no VS rulesets.
pub(super) fn repair(source: &str, fixes: &mut Repairs) -> Result<Option<String>, String> {
    let doc = Document::parse(source).map_err(|e| e.to_string())?;
    let root = doc.root_element();
    if root.attribute("Sdk") != Some("Microsoft.NET.Sdk") {
        return Ok(None);
    }
    let mut frameworks = root
        .children()
        .filter(|g| g.has_tag_name("PropertyGroup"))
        .flat_map(|g| g.children())
        .filter(|p| matches!(p.tag_name().name(), "TargetFramework" | "TargetFrameworks"));
    let Some(tfm) = frameworks.next() else {
        return Ok(None);
    };
    if frameworks.next().is_some()
        || !tfm.has_tag_name("TargetFramework")
        || tfm.has_attribute("Condition")
        || tfm.parent_element().unwrap().has_attribute("Condition")
    {
        return Ok(None);
    }
    let framework_http = matches!(
        tfm.text().unwrap_or_default().trim(),
        "net45"
            | "net451"
            | "net452"
            | "net46"
            | "net461"
            | "net462"
            | "net47"
            | "net471"
            | "net472"
            | "net48"
            | "net481"
    ) && !root.descendants().any(|n| {
        n.has_tag_name("PackageReference")
            && n.attribute("Include")
                .is_some_and(|v| v.eq_ignore_ascii_case("System.Net.Http"))
    });
    let mut edits = Vec::new();
    for group in root.children().filter(Node::is_element) {
        for item in group.children().filter(Node::is_element) {
            if group.has_tag_name("PropertyGroup")
                && item.has_tag_name("CodeAnalysisRuleSet")
                && item.attributes().len() == 0
                && item.text().is_some_and(|v| v.trim() == "AllRules.ruleset")
            {
                fixes.rulesets += 1;
                let start = item.range().start + source[item.range()].find('>').unwrap();
                edits.push((start..start, r#" Condition="'$(MSBuildRuntimeType)' != 'Core' Or Exists('AllRules.ruleset') Or '$(CodeAnalysisRuleSetDirectories)' != ''""#.into()));
            }
            if framework_http && group.has_tag_name("ItemGroup") && item.has_tag_name("Reference")
                && item.attributes().len()==1 && !item.children().any(|n|n.is_element())
                && let Some(attr)=item.attribute_node("Include")
                && attr.value().eq_ignore_ascii_case("System.Net.Http, Version=2.0.0.0, Culture=neutral, PublicKeyToken=b03f5f7f11d50a3a, processorArchitecture=MSIL") {
                fixes.http += 1;
                edits.push((attr.range_value(),"System.Net.Http".into()));
            }
        }
    }
    if edits.is_empty() {
        return Ok(None);
    }
    crate::rewrite(source, edits).map(Some)
}

#[cfg(test)]
mod tests {
    use super::convert;

    fn project(extra: &str) -> String {
        format!(
            "<Project><PropertyGroup><TargetFrameworkVersion>v4.7.2</TargetFrameworkVersion></PropertyGroup>{extra}</Project>"
        )
    }

    #[test]
    fn keeps_explicit_items_dependencies_and_configuration() {
        let items = r#"<ItemGroup>
    <Compile Include="Properties\AssemblyInfo.cs" />
    <Reference Include="Demo"><HintPath>..\packages\Demo.1.0\lib\Demo.dll</HintPath></Reference>
    <None Include="packages.config" />
    <ProjectReference Include="..\Lib\Lib.csproj"><Name>Lib</Name></ProjectReference>
  </ItemGroup>"#
            .replace('\n', "\r\n");
        let config = r#"<PropertyGroup Condition=" '$(Configuration)|$(Platform)' == 'Debug|AnyCPU' "><OutputPath>bin\Debug\</OutputPath></PropertyGroup>"#;
        let source = format!(r#"<?xml version="1.0"?>
<Project ToolsVersion="15.0" DefaultTargets="Build" xmlns="http://schemas.microsoft.com/developer/msbuild/2003">
  <Import Project="$(MSBuildExtensionsPath)\$(MSBuildToolsVersion)\Microsoft.Common.props" Condition="Exists('$(MSBuildExtensionsPath)\$(MSBuildToolsVersion)\Microsoft.Common.props')" />
  <PropertyGroup>
    <OutputType>Library</OutputType>
    <TargetFrameworkVersion>v4.8.1</TargetFrameworkVersion>
  </PropertyGroup>
  {config}
  <!-- 依赖 -->
  ITEMS
  <Import Project="$(MSBuildToolsPath)\Microsoft.CSharp.targets" />
</Project>"#).replace('\n', "\r\n").replace("ITEMS", &items);
        let output = convert(&source).unwrap();
        for expected in [
            r#"<Project Sdk="Microsoft.NET.Sdk">"#,
            "<TargetFramework>net481</TargetFramework>",
            "<GenerateAssemblyInfo>false</GenerateAssemblyInfo>",
            "<EnableDefaultItems>false</EnableDefaultItems>",
            "<AppendTargetFrameworkToOutputPath>false</AppendTargetFrameworkToOutputPath>",
            "<!-- 依赖 -->",
            config,
            &items,
        ] {
            assert!(output.contains(expected), "{expected}: {output}");
        }
        assert!(!output.contains("<Import"));
        assert!(!output.replace("\r\n", "").contains('\n'));
        assert!(convert(&output).is_err());
    }

    #[test]
    fn keeps_restore_mode_when_packages_were_migrated_first() {
        let restore = "<PropertyGroup><RestoreProjectStyle>PackageReference</RestoreProjectStyle></PropertyGroup>";
        let packages =
            r#"<ItemGroup><PackageReference Include="Demo" Version="1.0" /></ItemGroup>"#;
        let output = convert(&project(&format!("{restore}{packages}"))).unwrap();
        assert!(output.contains(restore));
        assert!(output.contains(packages));
    }

    #[test]
    fn distinguishes_console_forms_and_wpf() {
        let console = project("<PropertyGroup><OutputType>Exe</OutputType></PropertyGroup>");
        let output = convert(&console).unwrap();
        assert!(output.contains("<TargetFramework>net472</TargetFramework>"));
        assert!(output.contains("<OutputType>Exe</OutputType>"));
        assert!(!output.contains("UseWindowsForms") && !output.contains("UseWPF"));
        let forms = project(
            r#"<ItemGroup><Reference Include="System.Windows.Forms, Version=4.0.0.0" /></ItemGroup>"#,
        );
        assert!(
            convert(&forms)
                .unwrap()
                .contains("<UseWindowsForms>true</UseWindowsForms>")
        );
        let wpf = project(
            r#"<PropertyGroup><OutputType>WinExe</OutputType><ProjectTypeGuids>{60dc8134-eba5-43b8-bcc9-bb4bc16c2548};{FAE04EC0-301F-11D3-BF4B-00C04F79EFBC}</ProjectTypeGuids></PropertyGroup><ItemGroup><ApplicationDefinition Include="App.xaml" /><Page Include="Main.xaml" /></ItemGroup>"#,
        );
        let output = convert(&wpf).unwrap();
        assert!(output.contains("<UseWPF>true</UseWPF>"));
        assert!(output.contains(r#"<Page Include="Main.xaml" />"#));
        assert!(!output.contains("ProjectTypeGuids"));
    }

    #[test]
    fn rejects_ambiguous_or_unsupported_projects() {
        for extra in [
            "<PropertyGroup><TargetFrameworkVersion>v4.6</TargetFrameworkVersion></PropertyGroup>",
            "<PropertyGroup><TargetFramework>net48</TargetFramework></PropertyGroup>",
            "<PropertyGroup><TargetFrameworkProfile>Client</TargetFrameworkProfile></PropertyGroup>",
            "<PropertyGroup><ProjectTypeGuids>{349c5851-65df-11da-9384-00065b846f21}</ProjectTypeGuids></PropertyGroup>",
            "<PropertyGroup><OutputType>Module</OutputType></PropertyGroup>",
            "<PropertyGroup><EnableDefaultItems>true</EnableDefaultItems></PropertyGroup>",
            "<PropertyGroup><PostBuildEvent>publish</PostBuildEvent></PropertyGroup>",
            "<Import Project='custom/Microsoft.CSharp.targets'/>",
            "<Import Project='$(MSBuildToolsPath)/Microsoft.CSharp.targets' Condition='false'/>",
            "<Target Name='BeforeBuild'/>",
            "<Sdk Name='Example'/>",
        ] {
            assert!(convert(&project(extra)).is_err(), "{extra}");
        }
        for source in [
            "<Project/>",
            "<Project>",
            "<Project><PropertyGroup><TargetFrameworkVersion>vv4.8</TargetFrameworkVersion></PropertyGroup></Project>",
            "<Project><PropertyGroup Condition='x'><TargetFrameworkVersion>v4.8</TargetFrameworkVersion></PropertyGroup></Project>",
            "<Project><PropertyGroup><TargetFrameworkVersion>$(Version)</TargetFrameworkVersion></PropertyGroup></Project>",
            "<Project><PropertyGroup><TargetFrameworkVersion>v8.0</TargetFrameworkVersion></PropertyGroup></Project>",
        ] {
            assert!(convert(source).is_err(), "{source}");
        }
    }
}
