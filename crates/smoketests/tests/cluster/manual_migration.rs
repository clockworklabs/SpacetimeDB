use spacetimedb_smoketests::{random_string, require_dotnet, ModuleLanguage, Smoketest};
use std::fs;

const CSHARP_V1: &str = r#"
[SpacetimeDB.Table(Accessor = "Score", Public = true)]
public partial struct Score
{
    [SpacetimeDB.PrimaryKey]
    public uint Id;
    public uint Points;
}
"#;

/// `Points` widens from `uint` to `ulong`, which the automatic migration can't do.
const CSHARP_V2: &str = r#"
[SpacetimeDB.Table(Accessor = "Score", Public = true)]
public partial struct Score
{
    [SpacetimeDB.PrimaryKey]
    public uint Id;
    public ulong Points;
}
"#;

/// A `Migrate` that copies the old rows, with values only the new column type can hold.
const CSHARP_MIGRATE: &str = r#"
public static partial class MIGRATION_CLASS
{
    public static void Migrate(MigrationContext ctx)
    {
        foreach (var old in ctx.Dropped.score.Iter())
        {
            ctx.Db.Score.Insert(new Score { Id = old.id, Points = old.points * 1_000_000_000_000UL });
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
        .source(ModuleLanguage::CSharp, "manual-migration-v1", CSHARP_V1)
        .run()
        .unwrap();
    test.sql("INSERT INTO score (id, points) VALUES (1, 10)").unwrap();

    // Generate the migration for v2 into the v2 project.
    let module = test
        .prepare_csharp_module_source("manual-migration-v2", &database, CSHARP_V2)
        .unwrap();
    let server = test.server_url.clone();
    let module_arg = module.to_str().unwrap();
    test.spacetime(&[
        "migrate",
        "generate",
        &database,
        "--server",
        &server,
        "--module-path",
        module_arg,
        "--yes",
    ])
    .unwrap();
    let folder = fs::read_dir(module.join("Migrations"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .next()
        .expect("`migrate generate` should write a migration folder");
    assert!(folder.join("Dropped.g.cs").is_file());
    let migrate = folder.join("Migrate.cs");

    // The generated `Migrate` throws while the old table has rows, which aborts the publish.
    let publish_v2 = |test: &mut Smoketest| {
        test.publish()
            .current_database()
            .unwrap()
            .break_clients(true)
            .source(ModuleLanguage::CSharp, "manual-migration-v2", CSHARP_V2)
            .run()
    };
    let error = publish_v2(&mut test).expect_err("the generated `Migrate` should refuse to drop rows");
    assert!(
        format!("{error:#}").contains("rows of the old `score` table have not been migrated"),
        "{error:#}"
    );
    let output = test.sql("SELECT points FROM score WHERE id = 1").unwrap();
    assert_eq!(output.lines().last().unwrap().trim(), "10", "{output}");

    // A filled-in `Migrate` copies the rows into the new table.
    let class_name = format!("Migration_{}", folder.file_name().unwrap().to_str().unwrap());
    fs::write(&migrate, CSHARP_MIGRATE.replace("MIGRATION_CLASS", &class_name)).unwrap();
    publish_v2(&mut test).unwrap();
    let output = test.sql("SELECT points FROM score WHERE id = 1").unwrap();
    assert_eq!(output.lines().last().unwrap().trim(), "10000000000000", "{output}");

    // The host deletes the dropped tables once `Migrate` returns.
    let output = test.sql("SELECT table_name FROM st_table").unwrap();
    assert!(!output.contains("dropped."), "{output}");
}
