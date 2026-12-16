use roxmltree::Node;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Import {
    CommonProps,
    CSharpTargets,
    NuGetRestore,
    TeamTest,
    Custom,
}

// Only accept an Exists check on the imported file itself, never a compound condition.
fn exists(condition: &str, path: &str) -> bool {
    let Some((name, args)) = condition.split_once('(') else {
        return false;
    };
    let Some(arg) = args.strip_suffix(')').map(str::trim) else {
        return false;
    };
    name.trim().eq_ignore_ascii_case("Exists")
        && ['\'', '"'].into_iter().any(|q| {
            arg.strip_prefix(q)
                .and_then(|s| s.strip_suffix(q))
                .is_some_and(|s| s.eq_ignore_ascii_case(path))
        })
}

pub(super) fn classify(node: Node<'_, '_>) -> Import {
    use Import::*;
    if !node.is_element()
        || node.tag_name().name() != "Import"
        || node.parent_element() != Some(node.document().root_element())
        || node
            .children()
            .any(|n| !n.is_text() || !n.text().unwrap_or_default().trim().is_empty())
        || node
            .attributes()
            .any(|a| a.namespace().is_some() || !matches!(a.name(), "Project" | "Condition"))
    {
        return Custom;
    }
    let path = node.attribute("Project").unwrap_or("").trim();
    let condition = node.attribute("Condition").unwrap_or("").trim();
    let optional = exists(condition, path);
    match path.replace('/', "\\").to_ascii_lowercase().as_str() {
        r"$(msbuildextensionspath)\$(msbuildtoolsversion)\microsoft.common.props"
            if condition.is_empty() || optional =>
        {
            CommonProps
        }
        r"$(msbuildtoolspath)\microsoft.csharp.targets"
        | r"$(msbuildbinpath)\microsoft.csharp.targets"
            if condition.is_empty() || optional =>
        {
            CSharpTargets
        }
        r"$(solutiondir)\.nuget\nuget.targets" | r"$(solutiondir).nuget\nuget.targets"
            if optional =>
        {
            NuGetRestore
        }
        r"$(vstoolspath)\teamtest\microsoft.testtools.targets"
            if condition.is_empty() || optional =>
        {
            TeamTest
        }
        _ => Custom,
    }
}

pub(super) fn notes(root: Node<'_, '_>, sdk: bool, packages: bool) -> String {
    use Import::*;
    let mut notes = Vec::new();
    for node in root.children().filter(|n| n.tag_name().name() == "Import") {
        let note = match classify(node) {
            CommonProps if sdk => "Microsoft.Common.props（通用属性）由 SDK 接管",
            CSharpTargets if sdk => "Microsoft.CSharp.targets（C# 编译）由 SDK 接管",
            NuGetRestore if packages => "移除 NuGet.targets，改由 PackageReference 还原",
            NuGetRestore => "保留 NuGet.targets（未迁移包引用）",
            TeamTest if sdk => "移除 Microsoft.TestTools.targets（旧版测试构建）",
            TeamTest => "保留 Microsoft.TestTools.targets（旧版测试构建）",
            _ => continue,
        };
        if !notes.contains(&note) {
            notes.push(note);
        }
    }
    notes.join("；")
}
