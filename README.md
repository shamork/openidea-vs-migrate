# Visual Studio Project Migration for OpenIDEA

Convert legacy C# projects to SDK-style `.csproj` files, migrate NuGet references from `packages.config` to `PackageReference`, or do both together. The SDK conversion keeps the target framework; it is not a .NET upgrade.

## Preview and confirm

1. Save your files and commit or otherwise back up your work. Right-click a `.csproj`, `.sln` or `.slnx` in the Project view. For a solution, choose all C# projects or select a subset.
2. Choose the SDK conversion, NuGet migration or combined command. Review the diff and the summary of changed, skipped and blocked projects. Pay particular attention to removed build imports: removing legacy `Microsoft.TestTools.targets` may affect builds or test discovery.
3. **Cancel** to keep the preview without writing anything, or **confirm** to back up and update the listed projects. Blocked projects in a solution are skipped; the remaining changes can still be applied.
4. Review the resulting diff, restore dependencies, build and run your tests. The plugin does not launch external programs or run these steps for you.

## Permissions and file changes

- `project.read` reads the solution, selected project files and adjacent `packages.config` files to plan changes. It also lets the plugin check for changes since preview and verify backups.
- `project.write` is used only after confirmation. All three commands create backups and rewrite the affected `.csproj` files in place. The plugin does not rewrite the solution, delete `packages.config` or edit `NuGet.Config`.

## Backups and recovery

Backups are stored **beside each affected project file**. For `src/App/App.csproj`, the backup is in `src/App/`:

| Operation | Backup file |
| --- | --- |
| SDK conversion | `App.csproj.migrate-sdk.bak` |
| NuGet migration | `App.csproj.migrate-packages.bak` |
| Combined command | `App.csproj.migrate-both.bak` |
| SDK repair only, without a format or package conversion | `App.csproj.repair-sdk.bak` |

An existing backup with the same name is not overwritten. Move it somewhere safe before retrying. The plugin writes and verifies all planned backups before replacing any project file.

**A solution migration is not a single transaction.** If writing stops partway through, earlier projects may already be converted. Check the notification and your version-control diff. To undo a migration, preserve any later edits first, then copy the matching backup over the original `.csproj`. If you ran the two commands separately, undo them in reverse order.
