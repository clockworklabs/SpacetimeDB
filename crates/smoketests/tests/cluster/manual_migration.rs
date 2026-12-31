use spacetimedb_smoketests::{random_string, require_dotnet, ModuleLanguage, Smoketest};
use std::fs;

/// A module with one table. v1's `points` is a `uint`, and v2 widens it to a `ulong`, which the
/// automatic migration can't do. `Rank` has a direct index, and `ByPoints` is an index whose
/// accessor isn't its column's name.
fn csharp_module(points_type: &str) -> String {
    format!(
        r#"
[SpacetimeDB.Table(Public = true)]
[SpacetimeDB.Index.BTree(Accessor = "ByPoints", Columns = new[] {{ "Points" }})]
public partial struct Score
{{
    [SpacetimeDB.PrimaryKey]
    public uint Id;
    [SpacetimeDB.Unique]
    [SpacetimeDB.Index.Direct]
    public uint Rank;
    public {points_type} Points;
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
        if (ctx.Dropped.Score.Id.Find(1) is not { Points: 10 })
        {
            throw new System.InvalidOperationException("the old row wasn't found through its `Id` index");
        }
        if (ctx.Dropped.Score.Rank.Find(7) is not { Id: 1 })
        {
            throw new System.InvalidOperationException("the old row wasn't found through its `Rank` index");
        }
        var byPoints = 0;
        foreach (var _ in ctx.Dropped.Score.ByPoints.Filter(10u))
        {
            byPoints++;
        }
        if (byPoints != 1)
        {
            throw new System.InvalidOperationException("the old row wasn't found through its `ByPoints` index");
        }
        foreach (var old in ctx.Dropped.Score.Iter())
        {
            ctx.Db.Score.Insert(new Score { Id = old.Id, Rank = old.Rank, Points = old.Points * 1_000_000_000_000UL });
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
    test.sql("INSERT INTO score (id, rank, points) VALUES (1, 7, 10)")
        .unwrap();

    // Generate the migration for v2 into the v2 project.
    let v2 = csharp_module("ulong");
    let module = test
        .prepare_csharp_module_source("manual-migration-v2", &database, &v2)
        .unwrap();

    let relative_module = module.strip_prefix(test.project_dir.path()).unwrap();
    let generate = |test: &Smoketest, extra: &[&str]| {
        let mut args = vec![
            "migrate",
            "generate",
            &database,
            "--server",
            &test.server_url,
            "--module-path",
            relative_module.to_str().unwrap(),
            "--yes",
        ];
        args.extend_from_slice(extra);
        test.spacetime(&args)
    };

    // `migrate generate` doesn't replace a `Dropped.g.cs` that it didn't write.
    let elsewhere = test.project_dir.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let unrelated = "// Someone else's file.\n";
    fs::write(elsewhere.join("Dropped.g.cs"), unrelated).unwrap();
    let error = generate(&test, &["--out", elsewhere.to_str().unwrap()])
        .expect_err("`migrate generate` should refuse to replace an unrelated file");
    assert!(format!("{error:#}").contains("already exists"), "{error:#}");
    assert_eq!(fs::read_to_string(elsewhere.join("Dropped.g.cs")).unwrap(), unrelated);
    assert!(!elsewhere.join("Migrate.cs").exists());

    generate(&test, &[]).unwrap();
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
        format!("{error:#}").contains("rows of the old `Score` table have not been migrated"),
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
