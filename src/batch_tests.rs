use super::tests::{OLD, PKG};
use super::*;
use openidea_plugin::mock::MockHost;

const HTTP2: &str = "System.Net.Http, Version=2.0.0.0, Culture=neutral, PublicKeyToken=b03f5f7f11d50a3a, processorArchitecture=MSIL";

#[test]
fn repair_notifications_follow_written_projects_not_preview() {
    let h = setup("/project/solutions/Test.sln");
    let ctx = h.invocation();
    let rules = "<CodeAnalysisRuleSet>AllRules.ruleset</CodeAnalysisRuleSet>";
    h.add_file(
        "A/A.csproj",
        &OLD.replace(
            "</PropertyGroup>",
            &format!("{rules}{rules}</PropertyGroup>"),
        ),
    );
    let http = OLD.replace(
        "</ItemGroup>",
        &format!(r#"<Reference Include="{HTTP2}" /></ItemGroup>"#),
    );
    h.add_file("B/B.csproj", &sdk::convert(&http).unwrap());
    for confirm in [false, true] {
        h.answer_next_prompt(Some(&["all"]));
        h.answer_next_prompt(if confirm { Some(&[]) } else { None });
        Migration.run_command("migrate-sdk", &ctx, None).unwrap();
        if !confirm {
            assert!(h.notifications().is_empty());
        }
    }
    let messages = h.notifications();
    let rules = messages
        .iter()
        .find(|m| m.title.contains("MSB3884"))
        .unwrap();
    assert!(
        rules.body.contains("AllRules.ruleset")
            && rules.body.contains("A/A.csproj.migrate-sdk.bak")
            && rules.body.contains("2 处")
    );
    assert!(!rules.body.contains("B/B.csproj"));
    let http = messages
        .iter()
        .find(|m| m.title.contains("MSB3245"))
        .unwrap();
    assert!(
        http.body.contains("System.Net.Http")
            && http.body.contains("2.0.0.0")
            && http.body.contains("B/B.csproj.repair-sdk.bak")
    );
    assert!(!http.body.contains("A/A.csproj"));
}

#[test]
fn sdk_repairs_apply_to_new_and_previously_migrated_projects_once() {
    let h = setup("/project/A/A.csproj");
    let p = h.invocation().project().unwrap();
    let old=OLD.replace("</Project>",&format!(r#"<PropertyGroup Condition="'$(Configuration)'=='Debug'"><CodeAnalysisRuleSet>AllRules.ruleset</CodeAnalysisRuleSet></PropertyGroup><ItemGroup><Reference Include="{HTTP2}" /></ItemGroup></Project>"#));
    let sdk = sdk::convert(&old).unwrap();
    h.add_file("A/A.csproj", &old);
    let first = Change::prepare(&p, "A/A.csproj", "migrate-sdk")
        .unwrap()
        .unwrap();
    assert!(first.converted.contains("Exists('AllRules.ruleset')"));
    assert!(
        first
            .converted
            .contains(r#"<Reference Include="System.Net.Http" />"#)
    );
    h.add_file("A/A.csproj", &sdk);
    h.add_file("A/A.csproj.migrate-sdk.bak", &old);
    let repair = Change::prepare(&p, "A/A.csproj", "migrate-sdk")
        .unwrap()
        .unwrap();
    assert_eq!(repair.converted, first.converted);
    assert!(
        summary(std::slice::from_ref(&repair), &[], 0, "migrate-sdk").contains(".repair-sdk.bak")
    );
    apply(&p, &[repair]).unwrap();
    assert_eq!(p.read_file("A/A.csproj.migrate-sdk.bak").unwrap(), old);
    assert_eq!(p.read_file("A/A.csproj.repair-sdk.bak").unwrap(), sdk);
    assert!(
        Change::prepare(&p, "A/A.csproj", "migrate-sdk")
            .unwrap()
            .is_none()
    );
}

#[test]
fn keep_custom_rules_explicit_assemblies_and_package_only_inputs() {
    let h = setup("/project/A/A.csproj");
    let p = h.invocation().project().unwrap();
    let xml=OLD.replace("</Project>",&format!(r#"<PropertyGroup><CodeAnalysisRuleSet>custom.ruleset</CodeAnalysisRuleSet><CodeAnalysisRuleSet Condition="Exists('x')">AllRules.ruleset</CodeAnalysisRuleSet></PropertyGroup><ItemGroup><Reference Include="{HTTP2}"><HintPath>lib\Http.dll</HintPath></Reference><Reference Include="{HTTP2}"><SpecificVersion>True</SpecificVersion></Reference></ItemGroup></Project>"#));
    h.add_file("A/A.csproj", &xml);
    let sdk = Change::prepare(&p, "A/A.csproj", "migrate-sdk")
        .unwrap()
        .unwrap();
    assert_eq!(sdk.converted, sdk::convert(&xml).unwrap());
    let older = xml
        .replace("v4.6.2", "v4.0")
        .replace("<HintPath>lib\\Http.dll</HintPath>", "");
    h.add_file("A/A.csproj", &older);
    assert_eq!(
        Change::prepare(&p, "A/A.csproj", "migrate-sdk")
            .unwrap()
            .unwrap()
            .converted,
        sdk::convert(&older).unwrap()
    );
    h.add_file("A/A.csproj", &older.replace("v4.0", "v4.6.1"));
    assert!(
        Change::prepare(&p, "A/A.csproj", "migrate-packages")
            .unwrap()
            .unwrap()
            .converted
            .contains(HTTP2)
    );
}

#[test]
fn summary_distinguishes_actual_work_from_blocked_and_unchanged_projects() {
    let h = setup("/project/solutions/Test.sln");
    let p = h.invocation().project().unwrap();
    h.add_file("B/B.csproj", &sdk::convert(OLD).unwrap());
    h.add_file("C/C.csproj", &packages::convert(OLD, PKG).unwrap());
    let changes = ["A/A.csproj", "B/B.csproj", "C/C.csproj"]
        .map(|file| Change::prepare(&p, file, "migrate-both").unwrap().unwrap());
    let report = summary(
        &changes,
        &["Tests.csproj：旧版 MSTest".into()],
        9,
        "migrate-both",
    );
    assert!(
        report.contains("待迁移 3") && report.contains("无需迁移 9") && report.contains("需检查 1")
    );
    assert!(report.contains("SDK + NuGet\n• A/A.csproj"));
    assert!(report.contains("仅 NuGet\n• B/B.csproj"));
    assert!(report.contains("仅 SDK\n• C/C.csproj"));
    assert!(report.contains("Tests.csproj：旧版 MSTest"));
    assert!(report.contains(".migrate-both.bak"));
}

#[test]
fn sdk_only_prompt_does_not_claim_nuget_changes() {
    let h = setup("/project/A/A.csproj");
    let p = h.invocation().project().unwrap();
    let c = Change::prepare(&p, "A/A.csproj", "migrate-sdk")
        .unwrap()
        .unwrap();
    let report = summary(&[c], &[], 0, "migrate-sdk");
    assert!(report.contains("仅 SDK\n• A/A.csproj"));
    assert!(!report.contains("NuGet") && !report.contains("⚠"));
}

const RESTORE_IMPORT: &str = r#"<Import Project="$(SolutionDir)\.nuget\NuGet.targets" Condition="Exists('$(SolutionDir)\.nuget\NuGet.targets')" />"#;

#[test]
fn known_imports_are_explained_without_relaxing_custom_guards() {
    let h = setup("/project/A/A.csproj");
    let p = h.invocation().project().unwrap();
    let props = r#"<Import Project="$(MSBuildExtensionsPath)/$(MSBuildToolsVersion)/Microsoft.Common.props" Condition="Exists ( &quot;$(MSBuildExtensionsPath)/$(MSBuildToolsVersion)/Microsoft.Common.props&quot; )" />"#;
    let xml = OLD.replace("</Project>", &format!("{props}{RESTORE_IMPORT}</Project>"));
    h.add_file("A/A.csproj", &xml);
    let change = Change::prepare(&p, "A/A.csproj", "migrate-both")
        .unwrap()
        .unwrap();
    assert!(!change.converted.contains("<Import"));
    assert!(
        change.imports.contains("Microsoft.Common.props")
            && change.imports.contains("Microsoft.CSharp.targets")
            && change.imports.contains("移除 NuGet.targets")
    );
    let sdk = Change::prepare(&p, "A/A.csproj", "migrate-sdk")
        .unwrap()
        .unwrap();
    assert!(sdk.imports.contains("保留 NuGet.targets") && sdk.converted.contains(RESTORE_IMPORT));
    let custom = xml.replace("Exists (", "'$(Configuration)' == 'Debug' And Exists (");
    assert!(sdk::convert(&custom).is_err());
}

#[test]
fn teamtest_removal_warns_with_recoverable_backup_and_keeps_references() {
    let team = r#"<Import Project="$(VSToolsPath)\TeamTest\Microsoft.TestTools.targets" Condition="Exists('$(VSToolsPath)\TeamTest\Microsoft.TestTools.targets')" />"#;
    let choose = r#"<Choose><When Condition="'$(IsCodedUITest)' == 'True'"><ItemGroup><Reference Include="Microsoft.VisualStudio.TestTools.UITesting"/></ItemGroup></When></Choose>"#;
    let xml = OLD.replace("</Project>", &format!("<PropertyGroup><ProjectTypeGuids>{{3AC096D0-A1C2-E12C-1390-A8335801FDAB}}</ProjectTypeGuids></PropertyGroup>{choose}{team}</Project>"));
    let h = setup("/project/A/A.csproj");
    h.add_file("A/A.csproj", &xml);
    let p = h.invocation().project().unwrap();
    for id in ["migrate-sdk", "migrate-both", "migrate-packages"] {
        let c = Change::prepare(&p, "A/A.csproj", id).unwrap().unwrap();
        let report = summary(std::slice::from_ref(&c), &[], 0, id);
        assert!(c.converted.contains(choose));
        assert_eq!(c.converted.contains(team), id == "migrate-packages");
        assert_eq!(
            report.contains("Microsoft.TestTools.targets"),
            id != "migrate-packages"
        );
        if id != "migrate-packages" {
            assert!(report.contains(&format!("A/A.csproj.{id}.bak")));
            assert!(!c.converted.contains("ProjectTypeGuids"));
        }
    }
    assert!(
        sdk::convert(&xml.replace(
            choose,
            "<Choose><When Condition='x'><Target Name='Custom'/></When></Choose>"
        ))
        .is_err()
    );
    assert!(sdk::convert(&xml.replace("Exists(", "'$(Custom)' == '1' And Exists(")).is_err());
}

#[test]
fn legacy_restore_is_removed_only_when_packages_are_migrated() {
    let xml = OLD
        .replace(
            "</PropertyGroup>",
            "<RestorePackages>true</RestorePackages></PropertyGroup>",
        )
        .replace("</Project>", &format!("{RESTORE_IMPORT}</Project>"));
    for mode in ["migrate-sdk", "migrate-packages", "migrate-both"] {
        let h = setup("/project/A/A.csproj");
        h.add_file("A/A.csproj", &xml);
        let ctx = h.invocation();
        h.answer_next_prompt(Some(&[]));
        Migration.run_command(mode, &ctx, None).unwrap();
        let output = ctx.project().unwrap().read_file("A/A.csproj").unwrap();
        assert_eq!(output.contains(RESTORE_IMPORT), mode == "migrate-sdk");
        assert_eq!(output.contains("<RestorePackages>"), mode == "migrate-sdk");
        assert_eq!(output.contains("<PackageReference "), mode != "migrate-sdk");
        assert_eq!(
            output.contains("Microsoft.NET.Sdk"),
            mode != "migrate-packages"
        );
    }
    for custom in [
        xml.replace("Exists(", "!Exists("),
        xml.replace(".nuget", "custom"),
    ] {
        assert!(sdk::convert(&custom).unwrap_err().contains("NuGet.targets"));
        assert!(packages::convert(&custom, PKG).is_err());
    }
    assert!(
        packages::convert(
            &xml.replace("<RestorePackages>", r#"<RestorePackages Condition="x">"#),
            PKG
        )
        .is_err()
    );
}

#[test]
fn missing_config_is_not_an_error_or_a_reason_to_infer_packages() {
    for linked in [false, true] {
        let h = MockHost::install();
        let path = "Service/Service.csproj";
        let xml = if linked {
            OLD.to_owned()
        } else {
            OLD.replace(
                r#"<None Include="packages.config"/>"#,
                r#"<Reference Include="System.Web.Http"/>"#,
            )
        };
        h.add_file(path, &xml);
        h.select_paths(&["/project/Service/Service.csproj"]);
        let ctx = h.invocation();
        Migration
            .run_command("migrate-packages", &ctx, None)
            .unwrap();
        assert!(h.message_calls()[0].body.contains("packages.config"));
        assert!(h.opened_diffs().is_empty());
        assert!(
            !ctx.project()
                .unwrap()
                .exists("Service/Service.csproj.migrate-packages.bak")
                .unwrap()
        );
        if !linked {
            h.answer_next_prompt(Some(&[]));
            Migration.run_command("migrate-both", &ctx, None).unwrap();
            let output = ctx.project().unwrap().read_file(path).unwrap();
            assert!(output.contains("Microsoft.NET.Sdk") && output.contains("System.Web.Http"));
            assert!(!output.contains("PackageReference"));
        }
    }
}

const SLN: &str = r#"Microsoft Visual Studio Solution File, Format Version 12.00
Project("{1}") = "A, core", "..\A\A.csproj", "{2}"
EndProject
Project("{1}") = "B", "..\B\B.csproj", "{3}"
EndProject
Project("{1}") = "C", "..\C\C.csproj", "{4}"
EndProject
Project("{1}") = "Other", "..\x.vcxproj", "{5}"
EndProject"#;
const SLNX: &str = r#"<Solution><Folder Name="/Libraries/"><Project Path="../A/A.csproj"/><Project Path="../B/B.csproj"/></Folder><Project Path="../C/C.csproj"/><Project Path="../A/./A.csproj"/></Solution>"#;
fn setup(file: &str) -> MockHost {
    let h = MockHost::install();
    h.add_file("solutions/Test.sln", SLN);
    h.add_file("solutions/Test.slnx", SLNX);
    for dir in ["A", "B", "C", "Unlisted"] {
        h.add_file(&format!("{dir}/{dir}.csproj"), OLD);
        h.add_file(&format!("{dir}/packages.config"), PKG);
    }
    h.select_paths(&[file]);
    h
}
#[test]
fn combined_single_project_writes_one_backup_and_one_preview() {
    let h = setup("/project/A/A.csproj");
    let ctx = h.invocation();
    let p = ctx.project().unwrap();
    h.answer_next_prompt(Some(&[]));
    Migration.run_command("migrate-both", &ctx, None).unwrap();
    let xml = p.read_file("A/A.csproj").unwrap();
    assert!(xml.contains("Microsoft.NET.Sdk") && xml.contains("Version=\"[1.2.3]\""));
    assert_eq!(h.opened_diffs().len(), 1);
    assert_eq!(p.read_file("A/A.csproj.migrate-both.bak").unwrap(), OLD);
    assert_eq!(p.read_file("A/packages.config").unwrap(), PKG);
    assert!(!p.exists("A/A.csproj.migrate-sdk.bak").unwrap());
}
#[test]
fn solution_scope_and_mode_matrix() {
    for file in [
        "/project/solutions/Test.sln",
        "/project/solutions/Test.slnx",
    ] {
        for all in [true, false] {
            for mode in ["migrate-sdk", "migrate-packages", "migrate-both"] {
                let h = setup(file);
                let ctx = h.invocation();
                let p = ctx.project().unwrap();
                h.answer_next_prompt(Some(&[if all { "all" } else { "select" }]));
                if !all {
                    h.answer_next_prompt(Some(&["A/A.csproj", "C/C.csproj"]));
                }
                h.answer_next_prompt(Some(&[]));
                Migration.run_command(mode, &ctx, None).unwrap();
                for dir in ["A", "B", "C", "Unlisted"] {
                    let path = format!("{dir}/{dir}.csproj");
                    let xml = p.read_file(&path).unwrap();
                    if dir == "Unlisted" || (!all && dir == "B") {
                        assert_eq!(xml, OLD);
                        assert!(!p.exists(&format!("{path}.{mode}.bak")).unwrap());
                        continue;
                    }
                    assert_eq!(
                        xml.contains("Microsoft.NET.Sdk"),
                        mode != "migrate-packages"
                    );
                    assert_eq!(xml.contains("<PackageReference "), mode != "migrate-sdk");
                    assert_eq!(p.read_file(&format!("{path}.{mode}.bak")).unwrap(), OLD);
                }
                assert_eq!(
                    p.read_file(file).unwrap(),
                    if file.ends_with('x') { SLNX } else { SLN }
                );
            }
        }
    }
}
#[test]
fn mixed_solution_skips_done_and_never_half_converts_a_failed_project() {
    let h = setup("/project/solutions/Test.sln");
    let ctx = h.invocation();
    let p = ctx.project().unwrap();
    let sdk = sdk::convert(OLD).unwrap();
    h.add_file("A/A.csproj", &sdk);
    h.add_file("B/packages.config", "<broken");
    h.add_file("C/C.csproj", &packages::convert(OLD, PKG).unwrap());
    h.answer_next_prompt(Some(&["all"]));
    h.answer_next_prompt(Some(&[]));
    Migration.run_command("migrate-both", &ctx, None).unwrap();
    for file in ["A/A.csproj", "C/C.csproj"] {
        let text = p.read_file(file).unwrap();
        assert!(text.contains("Microsoft.NET.Sdk"));
        assert_eq!(text.matches("<PackageReference ").count(), 1);
    }
    assert_eq!(p.read_file("B/B.csproj").unwrap(), OLD);
    assert!(!p.exists("B/B.csproj.migrate-both.bak").unwrap());
}
#[test]
fn no_packages_or_already_sdk_and_cancel() {
    let h = MockHost::install();
    h.select_paths(&["/project/Test.slnx"]);
    h.add_file(
        "Test.slnx",
        r#"<Solution><Project Path="L.csproj"/><Project Path="S.csproj"/></Solution>"#,
    );
    let legacy = OLD.replace("<None Include=\"packages.config\"/>", "");
    h.add_file("L.csproj", &legacy);
    h.add_file("S.csproj", "<Project Sdk=\"Microsoft.NET.Sdk\"/>");
    let ctx = h.invocation();
    let p = ctx.project().unwrap();
    for choice in ["select", "all"] {
        h.answer_next_prompt(Some(&[choice]));
        h.answer_next_prompt(None);
        Migration.run_command("migrate-both", &ctx, None).unwrap();
        assert!(!p.exists("L.csproj.migrate-both.bak").unwrap());
        assert_eq!(p.read_file("L.csproj").unwrap(), legacy);
    }
    h.answer_next_prompt(Some(&["all"]));
    h.answer_next_prompt(Some(&[]));
    Migration.run_command("migrate-both", &ctx, None).unwrap();
    assert!(p.read_file("L.csproj").unwrap().contains("net462"));
    assert!(!p.exists("S.csproj.migrate-both.bak").unwrap());
}
#[test]
fn stale_package_input_stops_the_whole_batch_before_backup() {
    let h = setup("/project/solutions/Test.sln");
    let p = h.invocation().project().unwrap();
    let changes = ["A/A.csproj", "B/B.csproj"]
        .map(|file| Change::prepare(&p, file, "migrate-both").unwrap().unwrap());
    h.add_file("B/packages.config", &PKG.replace("1.2.3", "2.0.0"));
    assert!(matches!(apply(&p, &changes), Err(Error::Stale)));
    for c in changes {
        assert_eq!(p.read_file(&c.path).unwrap(), OLD);
        assert!(!p.exists(&c.backup).unwrap());
    }
}
#[test]
fn solution_cannot_target_outside_workspace_or_fall_back_to_unlisted_projects() {
    for target in [
        "../../escape.csproj",
        "D:\\elsewhere.csproj",
        "/elsewhere.csproj",
        "other.vbproj",
    ] {
        let h = setup("/project/solutions/Test.slnx");
        h.add_file(
            "solutions/Test.slnx",
            &format!(r#"<Solution><Project Path="{target}"/></Solution>"#),
        );
        h.answer_next_prompt(Some(&["all"]));
        h.answer_next_prompt(Some(&[]));
        assert!(
            Migration
                .run_command("migrate-sdk", &h.invocation(), None)
                .is_err()
        );
        assert!(h.opened_diffs().is_empty());
    }
}
