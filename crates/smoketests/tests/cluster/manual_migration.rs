use spacetimedb_smoketests::{random_string, require_dotnet, ModuleLanguage, Smoketest};
use std::fs;

/// A module with one table. v1's `points` is a `uint`, and v2 widens it to a `ulong`, which the
/// automatic migration can't do.
///
/// The accessor and field names are the canonical names: the host moves the old table to
/// `dropped.<canonical name>`, and the dropped handles look it up by accessor.
// TODO: Use C#-style accessors once the host keeps a dropped table's accessor names.
fn csharp_module(points_type: &str) -> String {
    format!(
        r#"
[SpacetimeDB.Table(Accessor = "score", Public = true)]
public partial struct Score
{{
    [SpacetimeDB.PrimaryKey]
    public uint id;
    public {points_type} points;
}}
"#
    )
}

/// A `Migrate` that copies the old rows, with values only the new column type can hold.
/// `NAMESPACE` and `MIGRATION_CLASS` are replaced with the generated migration's.
const CSHARP_MIGRATE: &str = r#"
namespace NAMESPACE;

public static partial class MIGRATION_CLASS
{
    public static void Migrate(MigrationContext ctx)
    {
        foreach (var old in ctx.Dropped.score.Iter())
        {
            ctx.Db.score.Insert(new Score { id = old.id, points = old.points * 1_000_000_000_000UL });
        }
    }
}
"#;

/// A manual migration of a C# module, from `spacetime migrate generate` to the published result:
/// the generated stub refuses to drop rows, and a filled-in `Migrate` copies them into the new table.
#[test]
fn csharp_manual_migration() {
    require_dotnet!();
    let mut test = Smoketest::builder().autopublish(false).build();
    let database = format!("manual-migration-{}", random_string());
    test.publish()
        .name(&database)
        .source(ModuleLanguage::CSharp, "manual-migration-v1", csharp_module("uint"))
        .run()
        .unwrap();
    test.sql("INSERT INTO score (id, points) VALUES (1, 10)").unwrap();

    // Generate the migration for v2 into the v2 project.
    let v2 = csharp_module("ulong");
    let module = test
        .prepare_csharp_module_source("manual-migration-v2", &database, &v2)
        .unwrap();
    test.spacetime(&[
        "migrate",
        "generate",
        &database,
        "--server",
        &test.server_url,
        "--module-path",
        module.to_str().unwrap(),
        "--yes",
    ])
    .unwrap();
    let folder = fs::read_dir(module.join("Migrations"))
        .unwrap()
        .next()
        .expect("`migrate generate` should write a migration folder")
        .unwrap()
        .path();

    let publish_v2 = |test: &mut Smoketest| {
        test.publish()
            .current_database()
            .unwrap()
            .break_clients(true)
            .source(ModuleLanguage::CSharp, "manual-migration-v2", &v2)
            .run()
    };
    let points = |test: &Smoketest| {
        let output = test.sql("SELECT points FROM score WHERE id = 1").unwrap();
        output.lines().last().unwrap().trim().to_owned()
    };

    // The generated `Migrate` throws while the old table has rows, which aborts the publish.
    let error = publish_v2(&mut test).expect_err("the generated `Migrate` should refuse to drop rows");
    assert!(
        format!("{error:#}").contains("rows of the old `score` table have not been migrated"),
        "{error:#}"
    );
    assert_eq!(points(&test), "10");

    // A filled-in `Migrate` copies the rows into the new table. `spacetime init` names the project
    // `StdbModule`, so the migration is in its root namespace's `Migrations`.
    let namespace = "StdbModule.Migrations";
    let migrate = folder.join("Migrate.cs");
    assert!(fs::read_to_string(&migrate)
        .unwrap()
        .contains(&format!("namespace {namespace};")));
    let class_name = format!("Migration_{}", folder.file_name().unwrap().to_str().unwrap());
    fs::write(
        &migrate,
        CSHARP_MIGRATE
            .replace("NAMESPACE", namespace)
            .replace("MIGRATION_CLASS", &class_name),
    )
    .unwrap();
    publish_v2(&mut test).unwrap();
    assert_eq!(points(&test), "10000000000000");
}
