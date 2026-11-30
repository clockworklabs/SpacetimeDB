namespace SpacetimeDB.Codegen.Tests;

using System.Collections.Immutable;
using System.Runtime.CompilerServices;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.MSBuild;
using Microsoft.CodeAnalysis.Text;
#if NET10_0_OR_GREATER
using Microsoft.CodeAnalysis.Diagnostics;
#endif

/// <summary>
/// Snapshot tests for the <c>SpacetimeDB.Codegen</c> library.
///
/// These run code generation for the sample projects in <c>fixtures</c>. We compare the generated code
/// to known-good examples of generated code using the Verify library: https://github.com/VerifyTests/Verify
///
/// If you need to update the generated code, you probably want to install the Verify.Terminal tool: https://github.com/VerifyTests/Verify.Terminal
/// Run <c>dotnet tool restore; dotnet verify accept</c> after changing the code generation to compare the old and new generated code and approve it.
/// You'll need to check the updated snapshots into Git with your PR; the .gitignores in this project are set up to add the right files.
/// </summary>
public static class GeneratorSnapshotTests
{
#if NET10_0_OR_GREATER
    private sealed class TestProjectOptions : AnalyzerConfigOptionsProvider
    {
        private sealed class Options : AnalyzerConfigOptions
        {
            public override bool TryGetValue(string key, out string value)
            {
                value = "true";
                return key == "build_property.IsTestProject";
            }
        }

        public override AnalyzerConfigOptions GlobalOptions { get; } = new Options();

        public override AnalyzerConfigOptions GetOptions(SyntaxTree tree) => GlobalOptions;

        public override AnalyzerConfigOptions GetOptions(AdditionalText textFile) => GlobalOptions;
    }

    private const string ModuleTargetFramework = "net10.0";
#else
    private const string ModuleTargetFramework = "net8.0";
#endif

    // Note that we can't use assembly path here because it will be put in some deep nested folder.
    // Instead, to get the test project directory, we can use the `CallerFilePath` attribute which will magically give us path to the current file.
    static string GetProjectDir([CallerFilePath] string path = "") => Path.GetDirectoryName(path)!;

    record struct StepOutput(string Key, IncrementalStepRunReason Reason, object Value);

    private class Fixture(
        string projectDir,
        CSharpCompilation sampleCompilation,
        string snapshotSuffix = ""
    )
    {
        public CSharpCompilation SampleCompilation { get; } = sampleCompilation;
        public CSharpParseOptions ParseOptions { get; } =
            (CSharpParseOptions)sampleCompilation.SyntaxTrees.First().Options;

        /// <summary>
        /// The same fixture compiled for WASM AOT. The generator emits WASM code when
        /// <c>SPACETIMEDB_WASM_AOT</c> is defined, and managed code otherwise.
        /// </summary>
        public Fixture WithWasmAot()
        {
            var options = ParseOptions.WithPreprocessorSymbols(
                ParseOptions.PreprocessorSymbolNames.Append("SPACETIMEDB_WASM_AOT")
            );
            var compilation = SampleCompilation
                .RemoveAllSyntaxTrees()
                .AddSyntaxTrees(
                    SampleCompilation.SyntaxTrees.Select(tree =>
                        CSharpSyntaxTree.ParseText(tree.GetText(), options, tree.FilePath)
                    )
                );
            return new(projectDir, compilation, snapshotSuffix + ".wasm");
        }

        public static async Task<Fixture> Compile(string name)
        {
            var targetFramework = name == "client" ? "netstandard2.1" : ModuleTargetFramework;
            var projectDir = Path.Combine(GetProjectDir(), "fixtures", name);
            using var workspace = MSBuildWorkspace.Create(
                new Dictionary<string, string> { ["TargetFramework"] = targetFramework }
            );
            var sampleProject = await workspace.OpenProjectAsync($"{projectDir}/{name}.csproj");
            var compilation = await sampleProject.GetCompilationAsync();
            return new(projectDir, (CSharpCompilation)compilation!);
        }

        public Task Verify(string fileName, object target)
        {
            if (
                (fileName == nameof(Module) || fileName == "ExtraCompilationErrors")
                && ModuleTargetFramework == "net10.0"
            )
            {
                fileName += ".net10";
            }
            fileName += snapshotSuffix;
            return Verifier
                .Verify(target)
                .UseDirectory($"{projectDir}/snapshots")
                .UseFileName(fileName);
        }

        private static CSharpGeneratorDriver CreateDriver(
            IIncrementalGenerator generator,
            CSharpParseOptions parseOptions
        )
        {
            return CSharpGeneratorDriver.Create(
                [generator.AsSourceGenerator()],
                driverOptions: new(
                    disabledOutputs: IncrementalGeneratorOutputKind.None,
                    trackIncrementalGeneratorSteps: true
                ),
                // Make sure generated files are parsed with the same language version and feature flags.
                parseOptions: parseOptions
            );
        }

        private async Task<IEnumerable<SyntaxTree>> RunAndCheckGenerator(
            IIncrementalGenerator generator
        )
        {
            var driver = CreateDriver(generator, ParseOptions);

            // Store the new driver instance - it contains the results and the cache.
            var driverAfterGen = driver.RunGenerators(SampleCompilation);
            var genResult = driverAfterGen.GetRunResult();

            // Verify the generated code against the snapshots.
            await Verify(generator.GetType().Name, genResult);

            CheckCacheWorking(SampleCompilation, driverAfterGen);

            return genResult.GeneratedTrees;
        }

        public GeneratorDriverRunResult RunGeneratorAndGetResult(IIncrementalGenerator generator)
        {
            var driver = CreateDriver(generator, ParseOptions);
            return driver.RunGenerators(SampleCompilation).GetRunResult();
        }

        public Task<CSharpCompilation> RunAndCheckGenerators(
            params IIncrementalGenerator[] generators
        ) => RunAndCheckGenerators(generators, unverified: []);

        /// <summary>
        /// Snapshots the output of <paramref name="generators"/>, and also adds the output of
        /// <paramref name="unverified"/> so the result compiles without snapshotting it.
        /// </summary>
        public async Task<CSharpCompilation> RunAndCheckGenerators(
            IIncrementalGenerator[] generators,
            IIncrementalGenerator[] unverified
        ) =>
            SampleCompilation.AddSyntaxTrees(
                (await Task.WhenAll(generators.Select(RunAndCheckGenerator)))
                    .SelectMany(output => output)
                    .Concat(
                        unverified.SelectMany(generator =>
                            RunGeneratorAndGetResult(generator).GeneratedTrees
                        )
                    )
            );
    }

    private static void CheckCacheWorking(
        CSharpCompilation sampleCompilation,
        GeneratorDriver driverAfterGen
    )
    {
        // Run again with a driver containing the cache and a trivially modified code to verify that the cache is working.
        var modifiedCompilation = sampleCompilation
            .RemoveAllSyntaxTrees()
            .AddSyntaxTrees(
                sampleCompilation.SyntaxTrees.Select(tree =>
                    tree.WithChangedText(
                        SourceText.From(
                            string.Join(
                                "\n",
                                tree.GetText().Lines.Select(line => $"{line} // Modified")
                            )
                        )
                    )
                )
            );

        var driverAfterRegen = driverAfterGen.RunGenerators(modifiedCompilation);

        var regenSteps = driverAfterRegen
            .GetRunResult()
            .Results.SelectMany(result => result.TrackedSteps)
            .Where(step => step.Key.StartsWith("SpacetimeDB."))
            .SelectMany(step =>
                step.Value.SelectMany(value => value.Outputs)
                    .Select(output => new StepOutput(step.Key, output.Reason, output.Value))
            )
            .ToImmutableArray();

        // Ensure that we have tracked steps at all.
        Assert.NotEmpty(regenSteps);

        // Ensure that all steps were cached.
        Assert.Empty(
            regenSteps.Where(step =>
                step.Reason
                    is not (IncrementalStepRunReason.Cached or IncrementalStepRunReason.Unchanged)
            )
        );
    }

    static IEnumerable<Diagnostic> GetCompilationErrors(Compilation compilation)
    {
        return compilation
            .Emit(Stream.Null)
            .Diagnostics.Where(diag => diag.Severity != DiagnosticSeverity.Hidden)
            // The order of diagnostics is not predictable, sort them by location to make the test deterministic.
            .OrderBy(diag => diag.GetMessage() + diag.Location.ToString());
    }

    static void AssertGeneratedCodeDoesNotUseInternalBound(CSharpCompilation compilation)
    {
        var generatedText = string.Join(
            "\n\n",
            compilation.SyntaxTrees.Select(tree => tree.GetText().ToString())
        );

        Assert.DoesNotContain("global::SpacetimeDB.Internal.Bound<", generatedText);
        Assert.Contains("global::SpacetimeDB.Bound<", generatedText);
    }

    static void AssertPublicBoundIsAvailableInRuntime(Compilation compilation)
    {
        var bound = compilation.GetTypeByMetadataName("SpacetimeDB.Bound`1");
        Assert.NotNull(bound);
        Assert.Equal(Accessibility.Public, bound!.DeclaredAccessibility);
    }

    static void AssertContextOwnership(Compilation compilation)
    {
        var runtimeAssembly = compilation
            .References.Select(compilation.GetAssemblyOrModuleSymbol)
            .OfType<IAssemblySymbol>()
            .FirstOrDefault(a => a.Name == "SpacetimeDB.Runtime");

        Assert.NotNull(runtimeAssembly);

        // Use the fixture's target, not the test host: the .NET 10 suite also compiles .NET 8 examples.
        var sharedContexts = (
            (CSharpParseOptions)compilation.SyntaxTrees.First().Options
        ).PreprocessorSymbolNames.Contains("NET10_0_OR_GREATER");
        foreach (
            var name in new[]
            {
                "SpacetimeDB.Local",
                "SpacetimeDB.ReducerContext",
                "SpacetimeDB.ProcedureContext",
                "SpacetimeDB.ProcedureTxContext",
                "SpacetimeDB.HandlerContext",
                "SpacetimeDB.HandlerTxContext",
                "SpacetimeDB.ViewContext",
                "SpacetimeDB.AnonymousViewContext",
                "SpacetimeDB.QueryBuilder",
            }
        )
        {
            var runtimeType = runtimeAssembly!.GetTypeByMetadataName(name);
            var generatedType = compilation.Assembly.GetTypeByMetadataName(name);
            if (sharedContexts)
            {
                Assert.NotNull(runtimeType);
                Assert.Equal(Accessibility.Public, runtimeType!.DeclaredAccessibility);
                Assert.Null(generatedType);
            }
            else
            {
                Assert.Null(runtimeType);
                Assert.NotNull(generatedType);
            }
            Assert.True(
                SymbolEqualityComparer.Default.Equals(
                    sharedContexts ? runtimeType : generatedType,
                    compilation.GetTypeByMetadataName(name)
                ),
                $"{name} must resolve to its owning assembly without ambiguity."
            );
        }

        // The legacy runtime shell remains on .NET 8, where generated code shadows it.
        var readOnlyName = "SpacetimeDB.Internal.LocalReadOnly";
        Assert.NotNull(runtimeAssembly!.GetTypeByMetadataName(readOnlyName));
        if (sharedContexts)
        {
            Assert.Null(compilation.Assembly.GetTypeByMetadataName(readOnlyName));
        }
        else
        {
            Assert.NotNull(compilation.Assembly.GetTypeByMetadataName(readOnlyName));
        }
    }

    static void AssertNoCs0436Diagnostics(Compilation compilation)
    {
        var diagnostics = compilation
            .Emit(Stream.Null)
            .Diagnostics.Where(diag => diag.Severity != DiagnosticSeverity.Hidden);

        Assert.DoesNotContain(diagnostics, d => d.Id == "CS0436");
    }

#if NET10_0_OR_GREATER
    // The plain .NET 10 snapshots record managed output, so these snapshot the WASM output too.
    // The Type generator's output doesn't depend on the mode, so it isn't snapshotted again.
    private static async Task<CSharpCompilation> RunWasmModuleGenerator(Fixture fixture)
    {
        var wasm = fixture.WithWasmAot();
        var output = await wasm.RunAndCheckGenerators([new Module()], unverified: [new Type()]);
        Assert.Empty(GetCompilationErrors(output));
        return output;
    }

    [Fact]
    public static async Task WasmHandlesDoNotCarryManagedRouting()
    {
        var fixture = await Fixture.Compile("server");
        var output = await RunWasmModuleGenerator(fixture);

        // Inspect active syntax, excluding managed-only preprocessor branches.
        var generated = string.Join(
            " ",
            output
                .SyntaxTrees.Skip(fixture.SampleCompilation.SyntaxTrees.Length)
                .SelectMany(tree => tree.GetRoot().DescendantTokens())
                .Select(token => token.Text)
        );
        Assert.DoesNotContain("TableAccessor", generated);
        Assert.DoesNotContain("__access", generated);
        Assert.DoesNotContain("__owner", generated);
        Assert.Contains("__ResolveScheduleInsertDataName", generated);
        Assert.DoesNotContain("unavailable in managed module tests", generated);
    }

    [Fact]
    public static async Task WasmSettingsAndExplicitNames() =>
        await RunWasmModuleGenerator(await Fixture.Compile("explicitnames"));

    [Fact]
    public static async Task NamespaceDeclarationsParseAndValidate()
    {
        var fixture = await Fixture.Compile("server");
        const string usings =
            "global using System; global using System.IO; "
            + "global using System.Collections.Generic; global using System.Linq;\n";
        CSharpCompilation Create(
            string name,
            string source,
            params MetadataReference[] references
        ) =>
            CSharpCompilation.Create(
                name,
                [CSharpSyntaxTree.ParseText(usings + source, fixture.ParseOptions)],
                fixture.SampleCompilation.References.Concat(references),
                new CSharpCompilationOptions(OutputKind.DynamicallyLinkedLibrary)
            );
        MetadataReference Emit(Compilation compilation)
        {
            using var dll = new MemoryStream();
            var emitted = compilation.Emit(dll);
            Assert.True(emitted.Success, string.Join("\n", emitted.Diagnostics));
            return MetadataReference.CreateFromImage(dll.ToArray());
        }
        MetadataReference Dependency(
            string name,
            string mounts = "",
            params MetadataReference[] references
        )
        {
            var compilation = Create(
                name,
                mounts
                    + $$"""
                    namespace {{name}} {
                        public class Marker { }
                        [SpacetimeDB.Table(Accessor = "{{name}}Row")]
                        public partial struct Row { public uint Id; }
                    }
                    """,
                references
            );
            var driver = CSharpGeneratorDriver.Create(
                [new Type().AsSourceGenerator(), new Module().AsSourceGenerator()],
                parseOptions: fixture.ParseOptions
            );
            driver.RunGeneratorsAndUpdateCompilation(
                compilation,
                out var output,
                out var diagnostics
            );
            Assert.Empty(diagnostics.Where(d => d.Severity == DiagnosticSeverity.Error));
            return Emit(output);
        }
        var auth = Dependency("Auth");
        var audit = Dependency("Audit");
        string Mount(
            string marker = "Auth.Marker",
            string accessor = "MyAuth",
            string? name = null
        ) =>
            $"[assembly: SpacetimeDB.Namespace(typeof({marker}), Accessor = \"{accessor}\"{(name is null ? "" : ", Name = " + SymbolDisplay.FormatLiteral(name, true))})]\n";
        GeneratorDriver Run(string source) =>
            CSharpGeneratorDriver
                .Create(
                    [new Module().AsSourceGenerator()],
                    parseOptions: fixture.ParseOptions,
                    driverOptions: new GeneratorDriverOptions(
                        IncrementalGeneratorOutputKind.None,
                        trackIncrementalGeneratorSteps: true
                    )
                )
                .RunGenerators(Create("Consumer", source, auth, audit));
        void Reject(string source, string message)
        {
            var diagnostics = Run(source).GetRunResult().Diagnostics;
            Assert.Contains(diagnostics, d => d.GetMessage().Contains(message));
            Assert.All(diagnostics, d => Assert.True(d.Location.IsInSource, d.ToString()));
        }

        object[] Parsed(GeneratorDriver driver) =>
            [
                .. driver
                    .GetRunResult()
                    .Results.Single()
                    .TrackedSteps["SpacetimeDB.Namespace.Parse"]
                    .Single()
                    .Outputs.SelectMany(o =>
                        ((System.Collections.IEnumerable)o.Value).Cast<object>()
                    ),
            ];
        Assert.Empty(Run(Mount(accessor: new string('a', 63))).GetRunResult().Diagnostics);
        Assert.Empty(Run(Mount(accessor: "public")).GetRunResult().Diagnostics);
        Assert.Empty(Run(Mount(name: new string('a', 63))).GetRunResult().Diagnostics);
        Assert.Empty(Run(Mount(accessor: "PUBLIC", name: "public")).GetRunResult().Diagnostics);
        Assert.Empty(Run(Mount(name: "class")).GetRunResult().Diagnostics);
        Reject(Mount(name: new string('a', 64)), "63 UTF-8 bytes");
        Reject(Mount(name: ""), "Name must be a nonempty database identifier");
        Reject(Mount(name: "st"), "reserved");
        Reject(Mount(accessor: "public", name: "auth_data"), "public scope");
        Reject(Mount(name: "PUBLIC"), "public scope");
        Reject(Mount(accessor: new string('a', 64)), "63 UTF-8 bytes");
        foreach (var name in new[] { "", "auth.data", "a-b", "1auth", " auth" })
            Reject(Mount(accessor: name), "database identifier");
        foreach (var name in new[] { "st", "ST", "spacetimedb", "pg_catalog", "PG_temp" })
            Reject(Mount(accessor: name), "reserved");
        foreach (var name in new[] { "GetType", "ToString", "Equals", "GetHashCode" })
            Reject(Mount(accessor: name), "receiver member");
        foreach (var accessor in new[] { "", "a.b", "a-b", "1auth", "@class", " auth" })
            Reject(Mount(accessor: accessor), "C# identifier");
        Reject("[assembly: SpacetimeDB.Namespace(typeof(Auth.Marker))]", "C# identifier");
        Reject("[assembly: SpacetimeDB.Namespace(null)]", "marker type");
        Reject(Mount("LocalMarker") + "public class LocalMarker { }", "cannot mount itself");
        Reject(Mount("System.String"), "no discovered module descriptor");
        Reject(Mount() + Mount("Audit.Marker", "MYAUTH"), "case-insensitive");
        Reject(Mount() + Mount("Audit.Marker", "MyAuth"), "accessor 'MyAuth'");
        Reject(
            Mount()
                + "[SpacetimeDB.Table(Accessor = \"MyAuth\")] public partial struct Row { public uint Id; }",
            "table accessor"
        );

        var oldLanguage = fixture.ParseOptions.WithLanguageVersion(LanguageVersion.CSharp13);
        var oldCompilation = Create("Consumer", "", auth, audit)
            .RemoveAllSyntaxTrees()
            .AddSyntaxTrees(CSharpSyntaxTree.ParseText(usings + Mount(), oldLanguage));
        var oldResult = CSharpGeneratorDriver
            .Create([new Module().AsSourceGenerator()], parseOptions: oldLanguage)
            .RunGenerators(oldCompilation)
            .GetRunResult();
        Assert.Contains(
            oldResult.Diagnostics,
            d => d.GetMessage().Contains("require .NET 10 and C# 14")
        );

        var original = Run(Mount());
        foreach (
            var source in new[]
            {
                Mount(accessor: "Other"),
                Mount(accessor: "class"),
                Mount(name: "auth_data"),
            }
        )
        {
            var changed = original.RunGenerators(Create("Consumer", source, auth, audit));
            Assert.Empty(changed.GetRunResult().Diagnostics);
            Assert.NotEqual(Assert.Single(Parsed(original)), Assert.Single(Parsed(changed)));
            Assert.Contains(
                changed
                    .GetRunResult()
                    .Results.Single()
                    .TrackedSteps["SpacetimeDB.Namespace.Parse"]
                    .SelectMany(s => s.Outputs),
                o => o.Reason == IncrementalStepRunReason.Modified
            );
        }

        // Read declarations from emitted DLL metadata, not the dependency's source trees.
        var parent = Dependency("Parent", Mount("Audit.Marker", "History", "audit_data"), audit);
        var sibling = Dependency(
            "Sibling",
            Mount("Audit.Marker", "History", "sibling_data"),
            audit
        );
        var compilation = Create(
            "Outer",
            Mount("Parent.Marker", "Left") + Mount("Sibling.Marker", "Right"),
            parent,
            sibling,
            auth,
            audit
        );
        var discoveryDriver = CSharpGeneratorDriver
            .Create(
                [new Module().AsSourceGenerator()],
                parseOptions: fixture.ParseOptions,
                driverOptions: new GeneratorDriverOptions(
                    IncrementalGeneratorOutputKind.None,
                    trackIncrementalGeneratorSteps: true
                )
            )
            .RunGenerators(compilation);

        static T Property<T>(object value, string name) =>
            (T)value.GetType().GetProperty(name)!.GetValue(value)!;

        static object Composition(GeneratorDriver driver) =>
            driver
                .GetRunResult()
                .Results.Single()
                .TrackedSteps["SpacetimeDB.Composition.Build"]
                .Single()
                .Outputs.Single()
                .Value;
        static object[] Nodes(object composition) =>
            [.. Property<System.Collections.IEnumerable>(composition, "Nodes").Cast<object>()];

        var tree = Composition(discoveryDriver);

        // Names are checked within their declaring scope, not across sibling libraries.
        Assert.Empty(discoveryDriver.GetRunResult().Diagnostics);

        var changedParent = Dependency(
            "Parent",
            Mount("Audit.Marker", "OtherHistory", "other_data"),
            audit
        );
        var changedDriver = discoveryDriver.RunGenerators(
            compilation.ReplaceReference(parent, changedParent)
        );
        Assert.Contains(
            changedDriver
                .GetRunResult()
                .Results.Single()
                .TrackedSteps["SpacetimeDB.Assembly.Discover"]
                .SelectMany(step => step.Outputs),
            output => output.Reason == IncrementalStepRunReason.Modified
        );
        Assert.NotEqual(tree, Composition(changedDriver));

        // Separate public contributors now share a scope: their identical History
        // accessors conflict even though each dependency compiled independently.
        var collision = discoveryDriver.RunGenerators(Create("Outer", "", parent, sibling, audit));
        Assert.Contains(
            collision.GetRunResult().Diagnostics,
            diagnostic =>
                diagnostic.GetMessage().Contains("scope 'public'")
                && diagnostic.GetMessage().Contains("Parent,")
                && diagnostic.GetMessage().Contains("Sibling,")
        );
        var sameName = Dependency(
            "Sibling",
            Mount("Audit.Marker", "OtherHistory", "audit_data"),
            audit
        );
        var nameCollision = discoveryDriver.RunGenerators(
            Create("Outer", "", parent, sameName, audit)
        );
        Assert.Contains(
            nameCollision.GetRunResult().Diagnostics,
            diagnostic => diagnostic.GetMessage().Contains("explicit database name 'audit_data'")
        );

        var publicLeft = Dependency("PublicLeft", Mount("Audit.Marker", "public", "public"), audit);
        var publicRight = Dependency(
            "PublicRight",
            Mount("Audit.Marker", "public", "public"),
            audit
        );
        var diamond = Composition(
            discoveryDriver.RunGenerators(Create("Outer", "", publicLeft, publicRight, audit))
        );
        Assert.True(Property<bool>(diamond, "IsValid"));
        var publicRoot = Assert.Single(Nodes(diamond));
        var contributors = Property<System.Collections.IEnumerable>(publicRoot, "Contributors")
            .Cast<string>()
            .ToArray();
        Assert.Equal(4, contributors.Length);
        Assert.Single(contributors, identity => identity.StartsWith("Audit,"));

        // Emit against an initial A, then replace it with an A that mounts B.
        // This models a cycle in referenced metadata without recursively building projects.
        MetadataReference Descriptor(
            string name,
            string mounts,
            params MetadataReference[] references
        ) =>
            Emit(
                Create(
                    name,
                    mounts
                        + $$"""
                        [assembly: SpacetimeDB.ModuleDescriptor(typeof({{name}}.Descriptor))]
                        namespace {{name}} {
                            public class Marker { }
                            public static class Descriptor { }
                        }
                        """,
                    references
                )
            );
        var initialA = Descriptor("CycleA", "");
        foreach (var accessor in new[] { "Child", "public" })
        {
            var cycleB = Descriptor("CycleB", Mount("CycleA.Marker", accessor, accessor), initialA);
            var cycleA = Descriptor("CycleA", Mount("CycleB.Marker", accessor, accessor), cycleB);
            var cycle = discoveryDriver.RunGenerators(Create("Outer", "", cycleA, cycleB));
            Assert.Contains(
                cycle.GetRunResult().Diagnostics,
                diagnostic =>
                    diagnostic.GetMessage().Contains("Namespace mount cycle:")
                    && diagnostic.GetMessage().Contains("CycleA,")
                    && diagnostic.GetMessage().Contains("CycleB,")
            );
        }

        // Referenced attributes have no source location. Validate against their owner,
        // not against the consuming root assembly.
        var invalid = Emit(
            Create(
                "SelfMountingDependency",
                """
                [assembly: SpacetimeDB.ModuleDescriptor(typeof(Descriptor))]
                [assembly: SpacetimeDB.Namespace(typeof(Marker), Accessor = "Self")]
                public class Marker { }
                public static class Descriptor { }
                """
            )
        );
        var invalidResult = discoveryDriver
            .RunGenerators(Create("Outer", "", invalid))
            .GetRunResult();
        Assert.Contains(
            invalidResult.Diagnostics,
            diagnostic =>
                diagnostic.GetMessage().Contains("SelfMountingDependency")
                && diagnostic.GetMessage().Contains("cannot mount itself")
        );
    }

    [Fact]
    public static async Task NamespaceGeneratedNameCollisions()
    {
        var fixture = await Fixture.Compile("server");
        (Compilation Output, ImmutableArray<Diagnostic> Diagnostics) Generate(string source)
        {
            var compilation = CSharpCompilation.Create(
                "CollisionProof",
                [
                    CSharpSyntaxTree.ParseText(
                        "global using System; global using System.IO; global using System.Collections.Generic;\n"
                            + source,
                        fixture.ParseOptions
                    ),
                ],
                fixture.SampleCompilation.References,
                new CSharpCompilationOptions(OutputKind.DynamicallyLinkedLibrary)
            );
            CSharpGeneratorDriver
                .Create(
                    [new Type().AsSourceGenerator(), new Module().AsSourceGenerator()],
                    parseOptions: fixture.ParseOptions
                )
                .RunGeneratorsAndUpdateCompilation(
                    compilation,
                    out var output,
                    out var diagnostics
                );
            return (output, diagnostics);
        }
        foreach (
            var (accessor, fields, symbol) in new[]
            {
                ("User", "[SpacetimeDB.Unique] public uint Count;", "Count"),
                (
                    "User",
                    "[SpacetimeDB.Unique] public uint Id; [SpacetimeDB.Unique] public uint __Id;",
                    "__Id"
                ),
                (
                    "User",
                    "[SpacetimeDB.Unique] public uint Id; [SpacetimeDB.Unique] public uint IdUniqueIndex;",
                    "IdUniqueIndex"
                ),
                ("User", "public uint UserCols;", "UserCols"),
                ("User", "[SpacetimeDB.PrimaryKey] public uint UserIxCols;", "UserIxCols"),
                ("Tables", "public uint Id;", "Tables"),
                ("ReadOnlyTables", "public uint Id;", "ReadOnlyTables"),
                ("Queries", "public uint Id;", "Queries"),
                ("__owner", "public uint Id;", "__owner"),
                ("User", "[SpacetimeDB.Unique] public uint access;", "__access"),
                ("GetType", "public uint Id;", "GetType"),
            }
        )
        {
            var (_, diagnostics) = Generate(
                $$"""
                [SpacetimeDB.Table(Accessor = "{{accessor}}")]
                public partial struct Row { {{fields}} }
                """
            );
            Assert.DoesNotContain(diagnostics, d => d.Id == "CS8785");
            Assert.True(
                diagnostics.Any(d =>
                    d.GetMessage().Contains("Generated C# name")
                    && d.GetMessage().Contains(symbol)
                    && d.Location.IsInSource
                ),
                $"Expected collision for {accessor}.{symbol}: {string.Join("\n", diagnostics)}"
            );
        }
        var (_, crossTableDiagnostics) = Generate(
            """
            [SpacetimeDB.Table(Accessor = "User")]
            [SpacetimeDB.Table(Accessor = "UserIx")]
            public partial struct Row { public uint Id; }
            """
        );
        Assert.Contains(
            crossTableDiagnostics,
            d =>
                d.GetMessage().Contains("UserIxCols")
                && d.GetMessage().Contains("table 'User'")
                && d.GetMessage().Contains("table 'UserIx'")
        );

        var (valid, validDiagnostics) = Generate(
            """
            [SpacetimeDB.Table(Accessor = "First")]
            [SpacetimeDB.Table(Accessor = "Second")]
            [SpacetimeDB.Table(Accessor = "db")]
            [SpacetimeDB.Table(Accessor = "from")]
            public partial struct Row { [SpacetimeDB.Unique] public uint @class; }
            """
        );
        Assert.Empty(validDiagnostics.Where(d => d.Severity == DiagnosticSeverity.Error));
        using var dll = new MemoryStream();
        var emitted = valid.Emit(dll);
        Assert.True(emitted.Success, string.Join("\n", emitted.Diagnostics));

        foreach (var name in new[] { "Get", "Create", "InstanceState" })
        {
            foreach (var attribute in new[] { "PrimaryKey", "Unique", "Index.BTree" })
            {
                var (output, diagnostics) = Generate(
                    $$"""
                    [SpacetimeDB.Table(Accessor = "User")]
                    public partial struct Row { [SpacetimeDB.{{attribute}}] public uint {{name}}; }
                    """
                );
                Assert.Empty(diagnostics.Where(d => d.Severity == DiagnosticSeverity.Error));
                using var assembly = new MemoryStream();
                var result = output.Emit(assembly);
                Assert.True(result.Success, string.Join("\n", result.Diagnostics));
            }
        }
    }
#endif

    [Fact]
    public static async Task TypeGeneratorOnClient()
    {
        var fixture = await Fixture.Compile("client");

        var compilationAfterGen = await fixture.RunAndCheckGenerators(
            new SpacetimeDB.Codegen.Type()
        );

        Assert.Empty(GetCompilationErrors(compilationAfterGen));
    }

#if NET10_0_OR_GREATER
    // Runs against the module runtime, which this project doesn't reference, so it compiles and
    // loads a check like `NamespaceDependenciesRegisterOnceInStableOrder` does, and like it is
    // .NET 10 only: the .NET 8 fixture's language version can't compile the runtime.
    [Fact]
    public static async Task RegisterMigrationBuildsMigrationsSection()
    {
        var fixture = await Fixture.Compile("server");
        var check = CSharpCompilation.Create(
            "MigrationCheck",
            [
                CSharpSyntaxTree.ParseText(
                    """
                    using System;
                    using System.Linq;
                    using SpacetimeDB.BSATN;
                    using SpacetimeDB.Internal;

                    public sealed class OldUser { }

                    public static class MigrationCheck {
                        // Bytes 1, 2, ..., so reading them in the wrong order gives a different hash.
                        private static byte[] Hash(int length) =>
                            Enumerable.Range(1, length).Select(i => (byte)i).ToArray();

                        private static RawTableDefV10 OldUserTable(ITypeRegistrar registrar) {
                            var type = registrar.RegisterType<OldUser>(_ => new AlgebraicType.Product(
                                [new AggregateElement("id", new AlgebraicType.U64(default))]
                            ));
                            return new RawTableDefV10(
                                SourceName: "OldUser",
                                ProductTypeRef: (uint)type.Ref_,
                                PrimaryKey: [],
                                Indexes: [],
                                Constraints: [],
                                Sequences: [],
                                TableType: TableType.User,
                                TableAccess: TableAccess.Public,
                                DefaultValues: [],
                                IsEvent: false
                            );
                        }

                        public static string[] Migration() {
                            var builder = new ModuleBuilder();
                            builder.RegisterMigration(Hash(32), dropped => dropped.RegisterTable(OldUserTable));
                            var migration = builder.BuildModuleDefinition().Sections
                                .OfType<RawModuleDefV10Section.Migrations>()
                                .Single()
                                .Migrations_.Single();
                            return [
                                migration.Name,
                                // The hash is the first field, so these are its bytes on the wire,
                                // which Rust reads with `u256::from_le_bytes`.
                                IStructuralReadWrite.ToBytes(migration)[..32].SequenceEqual(Hash(32)).ToString(),
                                string.Join(",", migration.Dropped.Sections.Select(section => section.GetType().Name)),
                            ];
                        }

                        public static string Rejection(int hashLength, bool twice) {
                            var builder = new ModuleBuilder();
                            try {
                                if (twice) builder.RegisterMigration(Hash(hashLength), _ => { });
                                builder.RegisterMigration(Hash(hashLength), _ => { });
                                return "";
                            } catch (ArgumentException e) {
                                return e.Message;
                            }
                        }
                    }
                    """,
                    fixture.ParseOptions
                ),
            ],
            fixture.SampleCompilation.References,
            new CSharpCompilationOptions(OutputKind.DynamicallyLinkedLibrary)
        );
        // The runtime is a project reference, so it's a compilation that has to be emitted too.
        var images = new Dictionary<string, byte[]>();
        void Emit(Compilation compilation)
        {
            foreach (var reference in compilation.References.OfType<CompilationReference>())
            {
                if (!images.ContainsKey(reference.Compilation.AssemblyName!))
                {
                    Emit(reference.Compilation);
                }
            }
            using var dll = new MemoryStream();
            var result = compilation.Emit(dll);
            Assert.True(result.Success, string.Join("\n", result.Diagnostics));
            images[compilation.AssemblyName!] = dll.ToArray();
        }
        Emit(check);

        var loadContext = new System.Runtime.Loader.AssemblyLoadContext(
            "MigrationCheck",
            isCollectible: true
        );
        loadContext.Resolving += (context, name) =>
            images.TryGetValue(name.Name!, out var image)
                ? context.LoadFromStream(new MemoryStream(image))
                : context.LoadFromAssemblyPath(
                    fixture
                        .SampleCompilation.References.OfType<PortableExecutableReference>()
                        .Single(r => Path.GetFileNameWithoutExtension(r.FilePath) == name.Name)
                        .FilePath!
                );
        try
        {
            var type = loadContext
                .LoadFromStream(new MemoryStream(images["MigrationCheck"]))
                .GetType("MigrationCheck")!;
            object Call(string method, params object[] args) =>
                type.GetMethod(method)!.Invoke(null, args)!;

            var name =
                "migration_" + string.Concat(Enumerable.Range(1, 32).Select(i => i.ToString("x2")));
            Assert.Equal<string[]>(
                [
                    name,
                    "True",
                    // No `Environment` section, which the host rejects in a dropped definition.
                    "Typespace,Types,Tables",
                ],
                (string[])Call("Migration")
            );
            Assert.StartsWith(
                "A schema hash is 32 bytes, got 31",
                (string)Call("Rejection", 31, false)
            );
            Assert.StartsWith(
                $"`{name}` is already registered",
                (string)Call("Rejection", 32, true)
            );
        }
        finally
        {
            loadContext.Unload();
        }
    }

    [Theory]
    [InlineData(false, false)]
    [InlineData(true, true)]
    public static async Task NamespaceDependenciesRegisterOnceInStableOrder(
        bool rootHasTable,
        bool mounted
    )
    {
        var fixture = await Fixture.Compile("server");
        const string usings =
            "global using System; global using System.IO; "
            + "global using System.Collections.Generic; global using System.Linq;\n";
        CSharpCompilation Create(
            string name,
            string source,
            params MetadataReference[] references
        ) =>
            CSharpCompilation.Create(
                name,
                [CSharpSyntaxTree.ParseText(usings + source, fixture.ParseOptions)],
                fixture.SampleCompilation.References.Concat(references),
                new CSharpCompilationOptions(OutputKind.DynamicallyLinkedLibrary)
            );
        CSharpCompilation Generate(CSharpCompilation input)
        {
            var driver = CSharpGeneratorDriver.Create(
                [new Type().AsSourceGenerator(), new Module().AsSourceGenerator()],
                parseOptions: fixture.ParseOptions
            );
            driver.RunGeneratorsAndUpdateCompilation(input, out var output, out var diagnostics);
            Assert.Empty(diagnostics.Where(d => d.Severity == DiagnosticSeverity.Error));
            Assert.Empty(GetCompilationErrors(output));
            return (CSharpCompilation)output;
        }
        var images = new Dictionary<string, byte[]>();
        MetadataReference Emit(CSharpCompilation compilation)
        {
            using var dll = new MemoryStream();
            var result = compilation.Emit(dll);
            Assert.True(result.Success, string.Join("\n", result.Diagnostics));
            var image = dll.ToArray();
            images[compilation.AssemblyName!] = image;
            return MetadataReference.CreateFromImage(image);
        }
        string Table(string name) =>
            $$"""
                namespace {{name}} {
                    public class Sentinel { }
                    [SpacetimeDB.Table(Scheduled = "{{name}}Reducer")]
                    public partial struct {{name}}Row {
                        [SpacetimeDB.PrimaryKey, SpacetimeDB.AutoInc] public ulong Id;
                        public SpacetimeDB.ScheduleAt ScheduledAt;
                        [SpacetimeDB.Default(7U)] public uint Value;
                    }
                    public static partial class Functions {
                        [SpacetimeDB.Reducer]
                        public static void {{name}}Reducer(SpacetimeDB.ReducerContext ctx, {{name}}Row row) { }
                        [SpacetimeDB.View(Accessor = "{{name}}View", Public = true)]
                        public static {{name}}Row? {{name}}View(SpacetimeDB.ViewContext ctx) => null;
                        [SpacetimeDB.View(Accessor = "{{name}}AnonymousView", Public = true)]
                        public static {{name}}Row? {{name}}AnonymousView(SpacetimeDB.AnonymousViewContext ctx) => null;
                    }
                }
                """;
        string Descriptor(CSharpCompilation compilation) =>
            Assert
                .Single(compilation.GetSymbolsWithName("AssemblyDescriptor", SymbolFilter.Type))
                .ToDisplayString(SymbolDisplayFormat.FullyQualifiedFormat);
        MethodDeclarationSyntax Method(CSharpCompilation compilation, string name) =>
            Assert.Single(
                compilation
                    .SyntaxTrees.SelectMany(tree => tree.GetRoot().DescendantNodes())
                    .OfType<ClassDeclarationSyntax>()
                    .Where(type => type.Identifier.ValueText == "ModuleRegistration")
                    .SelectMany(type => type.Members.OfType<MethodDeclarationSyntax>())
                    .Where(method => method.Identifier.ValueText == name)
            );

        var sharedCompilation = Generate(Create("Shared", Table("Shared")));
        var shared = Emit(sharedCompilation);
        var alphaCompilation = Generate(
            Create(
                "Alpha",
                Table("Alpha") + "public class AlphaLink { public Shared.Sentinel Value; }",
                shared
            )
        );
        var alpha = Emit(alphaCompilation);
        var betaCompilation = Generate(
            Create(
                "Beta",
                Table("Beta") + "public class BetaLink { public Shared.Sentinel Value; }",
                shared
            )
        );
        var beta = Emit(betaCompilation);
        var utility = Emit(
            Create("Utility", "public class UtilityLink { public Shared.Sentinel Value; }", shared)
        );
        var rootSource = rootHasTable
            ? Table("Root")
                + "[SpacetimeDB.Env] public struct RootEnvironment { public string TEST_SETTING; }"
            : "";
        if (mounted)
        {
            rootSource =
                "[assembly: SpacetimeDB.Namespace(typeof(Alpha.Sentinel), Accessor = \"Auth\")]\n"
                + "[assembly: SpacetimeDB.Namespace(typeof(Beta.Sentinel), Accessor = \"class\")]\n"
                + rootSource;
        }

        var root = Generate(Create("Root", rootSource, beta, utility, shared, alpha));
        var reordered = Generate(Create("Root", rootSource, alpha, shared, utility, beta));

        string[] Calls(CSharpCompilation compilation) =>
            [
                .. Method(compilation, "RegisterModule")
                    .DescendantNodes()
                    .OfType<InvocationExpressionSyntax>()
                    .Select(call => call.Expression.ToString())
                    .Where(call => call.EndsWith(".Register")),
            ];
        CSharpCompilation[] orderedDependencies = mounted
            ? [sharedCompilation, alphaCompilation, betaCompilation]
            : [alphaCompilation, betaCompilation, sharedCompilation];
        var expected = new[] { Descriptor(root) + ".Register" }
            .Concat(orderedDependencies.Select(c => Descriptor(c) + ".Register"))
            .ToArray();
        if (mounted)
        {
            var init = Method(root, "RegisterModule");
            var submodules = init.DescendantNodes()
                .OfType<InvocationExpressionSyntax>()
                .Where(call => call.Expression.ToString().EndsWith(".RegisterSubmodule"))
                .ToArray();
            Assert.Equal(
                ["\"Auth\"", "\"class\""],
                submodules.Select(call => call.ArgumentList.Arguments[0].ToString())
            );
        }
        Assert.Equal(expected, Calls(root));
        Assert.Equal(expected, Calls(reordered));

        var otherRoot = Generate(
            Create(
                "OtherRoot",
                "[assembly: SpacetimeDB.Namespace(typeof(Alpha.Sentinel), Accessor = \"OtherAuth\", Name = \"other_auth\")]\n"
                    + Table("OtherRoot"),
                alpha,
                shared
            )
        );
        var otherRootReference = Emit(otherRoot);

        GeneratorDriver TestDriver() =>
            CSharpGeneratorDriver.Create(
                [new Type().AsSourceGenerator(), new Module().AsSourceGenerator()],
                parseOptions: fixture.ParseOptions,
                optionsProvider: new TestProjectOptions()
            );
        var rootReference = Emit(root);
        var testCompilation = Create(
            "ModuleTests",
            $$"""
            public static class Tests {
                public static void Insert(SpacetimeDB.ReducerContext ctx) =>
                    ctx.Db.{{(mounted ? "Auth." : "")}}AlphaRow.Insert(new Alpha.AlphaRow());
                public static ulong Count(SpacetimeDB.ViewContext ctx) =>
                    ctx.Db.{{(mounted ? "Auth." : "")}}AlphaRow.Count;
                public static SpacetimeDB.IQuery<Alpha.AlphaRow> Query(SpacetimeDB.ViewContext ctx) =>
                    ctx.From.{{(mounted ? "Auth." : "")}}AlphaRow();
                {{(
                rootHasTable
                    ? "public static string Environment(SpacetimeDB.ReducerContext ctx) => ctx.Env.TEST_SETTING;"
                    : ""
            )}}
            }
            """,
            rootReference,
            alpha,
            beta,
            shared,
            utility
        );
        TestDriver()
            .RunGeneratorsAndUpdateCompilation(
                testCompilation,
                out var testOutput,
                out var testDiagnostics
            );
        Assert.Empty(testDiagnostics.Where(d => d.Severity == DiagnosticSeverity.Error));
        Assert.Empty(GetCompilationErrors(testOutput));
        Assert.Empty(testOutput.GetSymbolsWithName("ModuleRegistration", SymbolFilter.Type));
        Assert.Empty(testOutput.GetSymbolsWithName("AssemblyDescriptor", SymbolFilter.Type));
        Assert.DoesNotContain(
            testOutput.Assembly.GetAttributes(),
            a => a.AttributeClass?.ToDisplayString() == "SpacetimeDB.ModuleDescriptorAttribute"
        );
        if (rootHasTable && mounted)
        {
            var ambiguous = TestDriver()
                .RunGenerators(testCompilation.AddReferences(otherRootReference))
                .GetRunResult();
            var ambiguity = Assert.Single(
                ambiguous.Diagnostics.Where(d => d.Severity == DiagnosticSeverity.Error)
            );
            Assert.Contains(
                "multiple independent SpacetimeDB module roots",
                ambiguity.GetMessage()
            );
            Assert.Contains("OtherRoot", ambiguity.GetMessage());
            Assert.Empty(ambiguous.GeneratedTrees);

            var noModule = TestDriver()
                .RunGenerators(Create("UtilityTests", "public class Tests { }"))
                .GetRunResult();
            Assert.Empty(noModule.Diagnostics);
            Assert.Empty(noModule.GeneratedTrees);
        }

        // Both roots share the same dependency assemblies and runtime in one load context.
        var check = root.AddReferences(otherRootReference)
            .AddSyntaxTrees(
                CSharpSyntaxTree.ParseText(
                    $$"""
                using SpacetimeDB.Internal;
                using SpacetimeDB.BSATN;
                public static class SchemaCheck {
                    private static RawModuleDefV10 Build(Action<ModuleBuilder> register) {
                        var builder = new ModuleBuilder();
                        register(builder);
                        return builder.BuildModuleDefinition();
                    }

                    private static void Mutate(RawModuleDefV10 schema) {
                        foreach (var section in schema.Sections) {
                            switch (section) {
                                case RawModuleDefV10Section.Tables(var tables):
                                    foreach (var table in tables) {
                                        table.SourceName = "changed";
                                        table.PrimaryKey.Clear();
                                        table.Indexes.Clear();
                                        table.Sequences.Clear();
                                        table.DefaultValues.Clear();
                                    }
                                    break;
                                case RawModuleDefV10Section.Typespace(var typespace):
                                    typespace.Types.Clear();
                                    break;
                                case RawModuleDefV10Section.Views(var views):
                                    foreach (var view in views) view.Index = 999;
                                    break;
                                case RawModuleDefV10Section.Reducers(var reducers):
                                    foreach (var reducer in reducers) {
                                        reducer.Params.Clear();
                                        reducer.Visibility = FunctionVisibility.ClientCallable;
                                    }
                                    break;
                                case RawModuleDefV10Section.Schedules(var schedules):
                                    foreach (var schedule in schedules) schedule.FunctionName = "changed";
                                    break;
                                case RawModuleDefV10Section.Submodules(var children):
                                    foreach (var child in children) Mutate(child.Module);
                                    break;
                            }
                        }
                    }

                    private static void CheckIndependent(Action<ModuleBuilder> register) {
                        var first = Build(register);
                        var expected = IStructuralReadWrite.ToBytes(first);
                        var second = Build(register);
                        Mutate(first);
                        if (!expected.SequenceEqual(IStructuralReadWrite.ToBytes(second)))
                            throw new Exception("Registrations share mutable schema state");
                        System.Threading.Tasks.Parallel.For(0, 4, _ => {
                            if (!expected.SequenceEqual(IStructuralReadWrite.ToBytes(Build(register))))
                                throw new Exception("Repeated registration changed the schema");
                        });
                    }

                    public static string[] Run() {
                        var builder = new ModuleBuilder();
                        {{Descriptor(root)}}.RegisterModule(builder);
                        var namespaces = {{Descriptor(root)}}.CreateNamespaces();
                        var before = IStructuralReadWrite.ToBytes(builder.BuildModuleDefinition());
                        CheckIndependent({{Descriptor(otherRoot)}}.RegisterModule);
                        CheckIndependent({{Descriptor(root)}}.RegisterModule);
                        if (!before.SequenceEqual(IStructuralReadWrite.ToBytes(builder.BuildModuleDefinition())))
                            throw new Exception("Another composition changed the original schema");
                        var otherNamespaces = {{Descriptor(otherRoot)}}.CreateNamespaces();
                        if (otherNamespaces.Resolve({{SymbolDisplay.FormatLiteral(alphaCompilation.Assembly.Identity.ToString(), true)}}, "AlphaRow") != "OtherAuth.AlphaRow"
                            || otherNamespaces.ResolveSqlName({{SymbolDisplay.FormatLiteral(alphaCompilation.Assembly.Identity.ToString(), true)}}, "AlphaRow").Namespace != "OtherAuth"
                            || otherNamespaces.ResolveFunction({{SymbolDisplay.FormatLiteral(alphaCompilation.Assembly.Identity.ToString(), true)}}, "AlphaReducer", null) != "other_auth.alpha_reducer")
                            throw new Exception("Incorrect alternate root placement");
                        if (namespaces.Resolve({{SymbolDisplay.FormatLiteral(alphaCompilation.Assembly.Identity.ToString(), true)}}, "AlphaRow") != {{SymbolDisplay.FormatLiteral(
                    mounted ? "Auth.AlphaRow" : "AlphaRow",
                    true
                )}})
                            throw new Exception("Incorrect namespace placement");
                        if (Module.RootBuilder.BuildModuleDefinition().Sections.OfType<RawModuleDefV10Section.Tables>().Any())
                            throw new Exception("Schema registration modified the global builder");
                        try {
                            Module.ResolveName("Root", "RootRow");
                            throw new Exception("Schema registration installed global namespaces");
                        } catch (InvalidOperationException) { }
                        Module.InstallNamespaces(namespaces);
                        CheckIndependent({{Descriptor(otherRoot)}}.RegisterModule);
                        if (Module.ResolveName({{SymbolDisplay.FormatLiteral(alphaCompilation.Assembly.Identity.ToString(), true)}}, "AlphaRow")
                            != namespaces.Resolve({{SymbolDisplay.FormatLiteral(alphaCompilation.Assembly.Identity.ToString(), true)}}, "AlphaRow"))
                            throw new Exception("Registration replaced the installed host namespaces");
                        var schema = builder.BuildModuleDefinition();
                        return schema.Sections.OfType<RawModuleDefV10Section.Tables>()
                            .SelectMany(section => section.Tables_).Select(table => table.SourceName)
                            .Concat(schema.Sections.OfType<RawModuleDefV10Section.Submodules>()
                                .SelectMany(section => section.Submodules_)
                                .SelectMany(child => child.Module.Sections.OfType<RawModuleDefV10Section.Tables>()
                                    .SelectMany(section => section.Tables_)
                                    .Select(table => child.Namespace + "." + table.SourceName)))
                            .OrderBy(name => name).ToArray();
                    }
                }
                """,
                    fixture.ParseOptions
                )
            );
        Emit(check);
        void EmitDependencies(Compilation compilation)
        {
            foreach (var reference in compilation.References.OfType<CompilationReference>())
            {
                if (!images.ContainsKey(reference.Compilation.AssemblyName!))
                {
                    EmitDependencies(reference.Compilation);
                    Emit((CSharpCompilation)reference.Compilation);
                }
            }
        }
        EmitDependencies(root);
        var loadContext = new System.Runtime.Loader.AssemblyLoadContext(
            "SchemaRegistration",
            isCollectible: true
        );
        loadContext.Resolving += (context, name) =>
        {
            if (images.TryGetValue(name.Name!, out var image))
                return context.LoadFromStream(new MemoryStream(image));
            var reference = fixture
                .SampleCompilation.References.OfType<PortableExecutableReference>()
                .Single(r => Path.GetFileNameWithoutExtension(r.FilePath) == name.Name);
            return context.LoadFromAssemblyPath(reference.FilePath!);
        };
        try
        {
            var assembly = loadContext.LoadFromStream(new MemoryStream(images["Root"]));
            var tables = (string[])
                assembly.GetType("SchemaCheck")!.GetMethod("Run")!.Invoke(null, null)!;
            string[] expectedTables = mounted
                ? ["Auth.AlphaRow", "class.BetaRow", "SharedRow"]
                : ["AlphaRow", "BetaRow", "SharedRow"];
            Assert.Equal(
                expectedTables
                    .Concat(rootHasTable ? ["RootRow"] : Array.Empty<string>())
                    .OrderBy(name => name),
                tables
            );
        }
        finally
        {
            loadContext.Unload();
        }

        if (rootHasTable || mounted)
        {
            return;
        }

        foreach (var accessor in new[] { "public", "PUBLIC" })
        {
            var publicConsumer = Generate(
                Create(
                    "PublicAccessorConsumer",
                    $$"""
                    [assembly: SpacetimeDB.Namespace(typeof(Alpha.Sentinel), Accessor = "{{accessor}}")]
                    public static class Helpers {
                        public static void Insert(SpacetimeDB.ReducerContext ctx) =>
                            ctx.Db.AlphaRow.Insert(new Alpha.AlphaRow { Id = 1 });
                        public static ulong Count(SpacetimeDB.ViewContext ctx) => ctx.Db.AlphaRow.Count;
                        public static ulong Count(SpacetimeDB.AnonymousViewContext ctx) => ctx.Db.AlphaRow.Count;
                        public static SpacetimeDB.IQuery<Alpha.AlphaRow> Query(SpacetimeDB.ViewContext ctx) =>
                            ctx.From.AlphaRow();
                        public static SpacetimeDB.IQuery<Alpha.AlphaRow> Query(SpacetimeDB.AnonymousViewContext ctx) =>
                            ctx.From.AlphaRow();
                    }
                    """,
                    alpha,
                    shared
                )
            );
            Assert.Equal(
                new[]
                {
                    Descriptor(publicConsumer) + ".Register",
                    Descriptor(alphaCompilation) + ".Register",
                    Descriptor(sharedCompilation) + ".Register",
                },
                Calls(publicConsumer)
            );
            Assert.DoesNotContain(
                "RegisterSubmodule",
                Method(publicConsumer, "RegisterModule").ToString()
            );
        }

        string HttpModule(string name) =>
            $$"""
                namespace {{name}}Module {
                    using SpacetimeDB;
                    public static partial class Functions {
                        [HttpHandler]
                        public static HttpResponse {{name}}(HandlerContext ctx, HttpRequest request) =>
                            throw new Exception();
                        [HttpRouter]
                        public static Router Routes() => Router.New()
                            .Get("/short", Handlers.{{name}})
                            .Get("/qualified", global::SpacetimeDB.Handlers.{{name}});
                    }
                }
                """;
        // The library references a table-only module, which also generates a Handlers container.
        var httpLibrary = Emit(
            Generate(Create("HttpLibrary", HttpModule("LibraryHandler"), alpha, shared))
        );
        Generate(Create("HttpConsumer", HttpModule("RootHandler"), httpLibrary, alpha, shared));

        string Policy(string? policy) =>
            policy is null
                ? ""
                : $$"""
                    public static class NamingSettings {
                        [SpacetimeDB.Settings]
                        public const SpacetimeDB.CaseConversionPolicy Naming = SpacetimeDB.CaseConversionPolicy.{{policy}};
                    }
                    """;
        MetadataReference EmitRejected(CSharpCompilation input, string title)
        {
            var driver = CSharpGeneratorDriver.Create(
                [new Module().AsSourceGenerator()],
                parseOptions: fixture.ParseOptions
            );
            driver.RunGeneratorsAndUpdateCompilation(input, out var output, out var diagnostics);
            Assert.Contains(diagnostics, d => d.Descriptor.Title.ToString() == title);
            // Model an already-built DLL: consumers must recheck its placements rather
            // than trust that its own compilation ran the current generator's checks.
            return Emit((CSharpCompilation)output);
        }
        foreach (
            var (rootPolicy, dependencyPolicy) in new (string?, string?)[]
            {
                ("SnakeCase", "None"),
                (null, "None"),
                ("None", "SnakeCase"),
                ("None", "None"),
                ("SnakeCase", "SnakeCase"),
                (null, "SnakeCase"),
                ("None", null),
            }
        )
        {
            var dependency = Emit(
                Generate(
                    Create("PolicyDependency", Table("PolicyDependency") + Policy(dependencyPolicy))
                )
            );
            foreach (var mount in new[] { "", "public", "Named" })
            {
                var source =
                    (
                        mount.Length == 0
                            ? ""
                            : $"[assembly: SpacetimeDB.Namespace(typeof(PolicyDependency.Sentinel), Accessor = \"{mount}\")]\n"
                    ) + Policy(rootPolicy);
                var compilation = Create("PolicyConsumer", source, dependency);
                if (
                    mount != "Named"
                    && dependencyPolicy is not null
                    && dependencyPolicy != (rootPolicy ?? "SnakeCase")
                )
                {
                    var result = CSharpGeneratorDriver
                        .Create(
                            [new Module().AsSourceGenerator()],
                            parseOptions: fixture.ParseOptions
                        )
                        .RunGenerators(compilation)
                        .GetRunResult();
                    Assert.Contains(
                        result.Diagnostics,
                        diagnostic =>
                            diagnostic.Severity == DiagnosticSeverity.Error
                            && diagnostic.Descriptor.Title.ToString()
                                == "Conflicting case conversion policies"
                            && diagnostic.GetMessage().Contains("PolicyConsumer")
                            && diagnostic.GetMessage().Contains("PolicyDependency")
                            && diagnostic.GetMessage().Contains("SnakeCase")
                            && diagnostic.GetMessage().Contains("None")
                    );
                }
                else
                {
                    Generate(compilation);
                }
            }
        }

        // The same conflicting public contribution appears at two nested paths.
        var policyLeaf = Emit(Generate(Create("PolicyLeaf", Policy("None") + Table("PolicyLeaf"))));
        var policyParent = EmitRejected(
            Create(
                "PolicyParent",
                "[assembly: SpacetimeDB.Namespace(typeof(PolicyLeaf.Sentinel), Accessor = \"public\")]\n"
                    + "public class PolicyParentMarker { }",
                policyLeaf
            ),
            "Conflicting case conversion policies"
        );
        var policyResult = CSharpGeneratorDriver
            .Create([new Module().AsSourceGenerator()], parseOptions: fixture.ParseOptions)
            .RunGenerators(
                Create(
                    "PolicyRoot",
                    """
                    [assembly: SpacetimeDB.Namespace(typeof(PolicyParentMarker), Accessor = "Left")]
                    [assembly: SpacetimeDB.Namespace(typeof(PolicyParentMarker), Accessor = "Right")]
                    """,
                    policyParent,
                    policyLeaf
                )
            )
            .GetRunResult();
        foreach (var scope in new[] { "Left", "Right" })
        {
            Assert.Contains(
                policyResult.Diagnostics,
                d =>
                    d.Descriptor.Title.ToString() == "Conflicting case conversion policies"
                    && d.GetMessage().Contains($"scope '{scope}'")
                    && d.GetMessage().Contains("PolicyParent,")
                    && d.GetMessage().Contains("PolicyLeaf,")
            );
        }

        void CheckNestedRootOnly(MetadataReference dependency, string marker, string declaration)
        {
            const string title = "Root-only declarations in mounted dependency";
            var bridge = Emit(
                Generate(
                    Create(
                        "PublicBridge",
                        $"[assembly: SpacetimeDB.Namespace(typeof({marker}), Accessor = \"public\")]\n"
                            + "public class BridgeMarker { }",
                        dependency
                    )
                )
            );
            var parent = EmitRejected(
                Create(
                    "RestrictedParent",
                    "[assembly: SpacetimeDB.Namespace(typeof(BridgeMarker), Accessor = \"Child\")]\n"
                        + "public class ParentMarker { }",
                    bridge,
                    dependency
                ),
                title
            );
            var result = CSharpGeneratorDriver
                .Create([new Module().AsSourceGenerator()], parseOptions: fixture.ParseOptions)
                .RunGenerators(
                    Create(
                        "RestrictedRoot",
                        $$"""
                        [assembly: SpacetimeDB.Namespace(typeof(ParentMarker), Accessor = "Left")]
                        [assembly: SpacetimeDB.Namespace(typeof(ParentMarker), Accessor = "Right")]
                        [assembly: SpacetimeDB.Namespace(typeof({{marker}}), Accessor = "public")]
                        """,
                        parent,
                        bridge,
                        dependency
                    )
                )
                .GetRunResult();
            var errors = result
                .Diagnostics.Where(d => d.Severity == DiagnosticSeverity.Error)
                .ToArray();
            Assert.Equal(2, errors.Length);
            foreach (var path in new[] { "Left.Child", "Right.Child" })
            {
                Assert.Contains(
                    errors,
                    d =>
                        d.Descriptor.Title.ToString() == title
                        && d.GetMessage().Contains($"namespace '{path}'")
                        && d.GetMessage().Contains(declaration)
                );
            }
        }

        // An unrelated utility alone must not cause an otherwise empty module to register.
        var plainUtility = Emit(Create("PlainUtility", "public class PlainUtility { }"));
        var empty = Generate(Create("Empty", "", plainUtility));
        Assert.Empty(empty.GetSymbolsWithName("AssemblyDescriptor", SymbolFilter.Type));

        foreach (var kind in new[] { "Init", "ClientConnected", "ClientDisconnected" })
        {
            var lifecycle = Emit(
                Generate(
                    Create(
                        "LifecycleDependency",
                        $$"""
                        public class Marker { }
                        public static partial class LifecycleFunctions {
                            [SpacetimeDB.Reducer(SpacetimeDB.ReducerKind.{{kind}})]
                            public static void Handle(SpacetimeDB.ReducerContext ctx) { }
                        }
                        """
                    )
                )
            );
            CheckNestedRootOnly(lifecycle, "Marker", "LifecycleFunctions.Handle (" + kind + ")");
            // The same dependency can still be published alone or merged into the root scope.
            Generate(Create("FlatLifecycleConsumer", "", lifecycle));
            Generate(
                Create(
                    "PublicLifecycleConsumer",
                    "[assembly: SpacetimeDB.Namespace(typeof(Marker), Accessor = \"public\")]",
                    lifecycle
                )
            );
        }

        foreach (
            var (source, declaration) in new[]
            {
                (
                    "#pragma warning disable STDB_UNSTABLE\n"
                        + """
                        public static class Rules {
                            [SpacetimeDB.ClientVisibilityFilter]
                            public static readonly SpacetimeDB.Filter Visible =
                                new SpacetimeDB.Filter.Sql("SELECT * FROM Entry");
                        }
                        """,
                    "row-level security filters"
                ),
                (
                    "[SpacetimeDB.Env] public struct Settings { public string SECRET; }",
                    "environment variables"
                ),
            }
        )
        {
            // These declarations must register even without tables or functions in the assembly.
            var dependencyCompilation = Generate(
                Create("RestrictedDependency", source + "\npublic class Entry { }")
            );
            var dependencyDescriptor = Descriptor(dependencyCompilation);
            var dependency = Emit(dependencyCompilation);
            CheckNestedRootOnly(dependency, "Entry", declaration);
            if (declaration == "row-level security filters")
            {
                Assert.Contains(
                    Method(dependencyCompilation, "Register")
                        .DescendantNodes()
                        .OfType<InvocationExpressionSyntax>(),
                    call =>
                        call.Expression.ToString() == "builder.RegisterClientVisibilityFilter"
                        && call.ArgumentList.Arguments.Single().ToString()
                            == "global::Rules.Visible"
                );
            }
            foreach (
                var mount in new[]
                {
                    "",
                    "[assembly: SpacetimeDB.Namespace(typeof(Entry), Accessor = \"public\")]",
                }
            )
            {
                var consumer = Generate(Create("PublicConsumer", mount, dependency));
                Assert.Equal(
                    new[]
                    {
                        Descriptor(consumer) + ".Register",
                        dependencyDescriptor + ".Register",
                    },
                    Calls(consumer)
                );
            }
        }

        // Outbox tables are root-only, even in an unmounted dependency.
        var outboxDependency = Emit(
            Generate(
                Create(
                    "OutboxDependency",
                    """
                    namespace Remote {
                        [SpacetimeDB.Type] public partial struct Identity { public SpacetimeDB.Identity Value; }
                        public abstract class Ping : SpacetimeDB.Internal.IOutboxReceiver {
                            public const string ReducerName = "ping";
                            public const string SignatureHash = "0000000000000000000000000000000000000000000000000000000000000000";
                        }
                    }
                    [SpacetimeDB.Table(Accessor = "PingOutbox", Outbox = typeof(Remote.Ping))]
                    public partial struct PingRow {
                        [SpacetimeDB.PrimaryKey, SpacetimeDB.AutoInc] public ulong Id;
                        [SpacetimeDB.Target] public Remote.Identity Target;
                    }
                    """
                )
            )
        );
        var outboxResult = CSharpGeneratorDriver
            .Create([new Module().AsSourceGenerator()], parseOptions: fixture.ParseOptions)
            .RunGenerators(Create("OutboxConsumer", "", outboxDependency))
            .GetRunResult();
        Assert.Equal(
            "Dependency 'OutboxDependency, Version=0.0.0.0, Culture=neutral, PublicKeyToken=null' declares outbox tables (PingOutbox). Outbox tables are only supported in the root assembly.",
            Assert
                .Single(outboxResult.Diagnostics, d => d.Severity == DiagnosticSeverity.Error)
                .GetMessage()
        );

        // Empty environment schemas contain no keys and are permitted by the host.
        var emptyEnvironment = Emit(
            Generate(Create("EmptyEnvironment", "[SpacetimeDB.Env] public struct Settings { }"))
        );
        Generate(
            Create(
                "EmptyEnvironmentConsumer",
                "[assembly: SpacetimeDB.Namespace(typeof(Settings), Accessor = \"Auth\")]",
                emptyEnvironment
            )
        );
    }
#endif

    [Fact]
    public static async Task TypeAndModuleGeneratorsOnServer()
    {
        var fixture = await Fixture.Compile("server");
        var compilationAfterGen = await fixture.RunAndCheckGenerators(
            new SpacetimeDB.Codegen.Type(),
            new SpacetimeDB.Codegen.Module()
        );

        Assert.Empty(GetCompilationErrors(compilationAfterGen));

        AssertPublicBoundIsAvailableInRuntime(compilationAfterGen);
        AssertContextOwnership(compilationAfterGen);
        AssertGeneratedCodeDoesNotUseInternalBound(compilationAfterGen);

        // Regression guard for user-reported warning spam:
        // make sure a downstream "user" file that references SpacetimeDB.Local doesn't trigger CS0436.
        var userCode =
            "namespace User; public sealed class UseLocal { public SpacetimeDB.Local Db; }";
        var userTree = CSharpSyntaxTree.ParseText(userCode, fixture.ParseOptions);
        var compilationWithUserCode = compilationAfterGen.AddSyntaxTrees(userTree);
        AssertNoCs0436Diagnostics(compilationWithUserCode);
    }

    [Fact]
    public static async Task SettingsAndExplicitNames()
    {
        var fixture = await Fixture.Compile("explicitnames");

        var compilationAfterGen = await fixture.RunAndCheckGenerators(
            new SpacetimeDB.Codegen.Type(),
            new SpacetimeDB.Codegen.Module()
        );

        Assert.Empty(GetCompilationErrors(compilationAfterGen));

        AssertPublicBoundIsAvailableInRuntime(compilationAfterGen);
        AssertContextOwnership(compilationAfterGen);
    }

    [Fact]
    public static async Task Migrations()
    {
        var fixture = await Fixture.Compile("migrations");

        var compilationAfterGen = await fixture.RunAndCheckGenerators(
            new SpacetimeDB.Codegen.Type(),
            new SpacetimeDB.Codegen.Module()
        );

        // The only errors are uses of `MigrationContext`, which isn't generated yet.
        Assert.All(
            GetCompilationErrors(compilationAfterGen)
                .Where(d => d.Severity == DiagnosticSeverity.Error),
            error => Assert.Contains("'MigrationContext'", error.GetMessage())
        );
    }

    [Fact]
    public static async Task CSharpKeywordIdentifiersAreEscapedInGeneratedCode()
    {
        var fixture = await Fixture.Compile("server");

        const string source = """
            using SpacetimeDB;

            [SpacetimeDB.Table]
            public partial struct KeywordTable
            {
                [SpacetimeDB.PrimaryKey]
                public ulong @class;

                public int @params;
            }

            [SpacetimeDB.Table(Accessor = "event")]
            public partial struct AccessorKeywordTable
            {
                [SpacetimeDB.PrimaryKey]
                [SpacetimeDB.Index.BTree(Accessor = "params")]
                public int Id;
            }

            [SpacetimeDB.Table]
            public partial struct @class
            {
                [SpacetimeDB.PrimaryKey]
                public int Id;
            }

            [SpacetimeDB.Table]
            public partial struct TimestampPrimaryKeyTable
            {
                [SpacetimeDB.PrimaryKey]
                public Timestamp CreatedAt;
            }

            public static partial class KeywordApis
            {
                [SpacetimeDB.Reducer]
                public static void KeywordReducer(ReducerContext ctx, int @params, string @class)
                {
                    _ = @params;
                    _ = @class;
                }

                [SpacetimeDB.Reducer]
                public static void @class(ReducerContext ctx)
                {
                }

                [SpacetimeDB.Procedure]
                public static int KeywordProcedure(ProcedureContext ctx, int @params, int @class)
                {
                    return @params + @class;
                }

                [SpacetimeDB.Procedure]
                public static void @params(ProcedureContext ctx)
                {
                }
            }
            """;

        var tree = CSharpSyntaxTree.ParseText(
            source,
            fixture.ParseOptions,
            path: "KeywordNames.cs"
        );
        var compilation = fixture.SampleCompilation.AddSyntaxTrees(tree);

        var driver = CSharpGeneratorDriver.Create(
            [
                new SpacetimeDB.Codegen.Type().AsSourceGenerator(),
                new SpacetimeDB.Codegen.Module().AsSourceGenerator(),
            ],
            driverOptions: new(
                disabledOutputs: IncrementalGeneratorOutputKind.None,
                trackIncrementalGeneratorSteps: true
            ),
            parseOptions: fixture.ParseOptions
        );

        var runResult = driver.RunGenerators(compilation).GetRunResult();
        var compilationAfterGen = compilation.AddSyntaxTrees(runResult.GeneratedTrees);

        Assert.Empty(GetCompilationErrors(compilationAfterGen));
    }

    [Fact]
    public static void DirectIndexDiagnostics()
    {
        const string source = """
            using SpacetimeDB;

            [Table(Accessor = "MemoryRows")]
            [Table(Accessor = "DiskRows", CachePolicy = TableCachePolicy.RequiredOnDisk)]
            [SpacetimeDB.Index.BTree(Table = "MemoryRows", Accessor = "Existing", Columns = new[] { nameof(Conflict) })]
            public partial struct IndexKeys
            {
                [Unique, SpacetimeDB.Index.Direct]
                public int Signed;

                [Unique(Table = "MemoryRows"), SpacetimeDB.Index.Direct]
                public uint ScopedUnique;

                [Unique, SpacetimeDB.Index.Direct]
                public uint CacheRestricted;

                [PrimaryKey, SpacetimeDB.Index.Direct(Table = "MemoryRows")]
                public uint Conflict;

                [Unique, SpacetimeDB.Index.Direct(Table = "Missing")]
                public uint UnknownTable;

                [Unique, SpacetimeDB.Index.Direct(Name = "shared_index")]
                public uint SharedName;

                [Unique, SpacetimeDB.Index.Direct(Table = "MemoryRows", Accessor = "invalid name")]
                public uint InvalidAccessor;

                [Unique]
                [SpacetimeDB.Index.Direct(Table = "MemoryRows")]
                [SpacetimeDB.Index.Direct(Table = "MemoryRows", Accessor = "Other")]
                public uint Duplicate;

                [SpacetimeDB.Index.Direct]
                public static uint Static;
            }

            public struct PlainRow
            {
                [SpacetimeDB.Index.Direct]
                public uint Id;
            }

            [Table(Accessor = "FirstTable")]
            [Table(Accessor = "SecondTable")]
            public partial struct EmptyIndexName
            {
                [Unique, SpacetimeDB.Index.Direct(Accessor = "class", Name = "")]
                public uint Id;
            }
            """;

        var references = ((string)AppContext.GetData("TRUSTED_PLATFORM_ASSEMBLIES")!)
            .Split(Path.PathSeparator)
            .Append(typeof(TableAttribute).Assembly.Location)
            .Distinct()
            .Select(path => MetadataReference.CreateFromFile(path));
        var compilation = CSharpCompilation.Create(
            "InvalidDirectIndexes",
            [CSharpSyntaxTree.ParseText(source)],
            references,
            new CSharpCompilationOptions(OutputKind.DynamicallyLinkedLibrary)
        );
        Assert.Empty(
            compilation.GetDiagnostics().Where(d => d.Severity == DiagnosticSeverity.Error)
        );
        var driver = CSharpGeneratorDriver.Create(
            [new SpacetimeDB.Codegen.Module().AsSourceGenerator()]
        );
        var diagnostics = driver
            .RunGenerators(compilation)
            .GetRunResult()
            .Diagnostics.OrderBy(d => d.Location.SourceSpan.Start)
            .Select(d => d.GetMessage());

        Assert.Equal(
            [
                "A direct index requires a byte, ushort, uint, or ulong column. 'Signed' has type 'int'.",
                "A direct index requires [PrimaryKey] or [Unique] on 'DiskRows.ScopedUnique'.",
                "A direct index on 'DiskRows.CacheRestricted' requires CachePolicy = RequiredInMemory.",
                "Replace the single-column B-tree index on 'MemoryRows.Conflict' with the direct index.",
                "Unknown table accessor 'Missing' for the direct index on 'UnknownTable'.",
                "Specify Table when setting Name on the direct index on 'SharedName' for a row shared by multiple tables.",
                "The direct index accessor 'invalid name' must be a C# identifier.",
                "Only one direct index can be declared on 'MemoryRows.Duplicate'.",
                "A direct index must be declared on a table column. 'Static' is not a table column.",
                "[Index.Direct] requires a [Table] column.",
            ],
            diagnostics
        );

        var wrongTargets = compilation.AddSyntaxTrees(
            CSharpSyntaxTree.ParseText(
                """
                [assembly: SpacetimeDB.Index.Direct]
                [module: SpacetimeDB.Index.Direct]
                """
            )
        );
        Assert.Equal(2, wrongTargets.GetDiagnostics().Count(d => d.Id == "CS0592"));
        Assert.Null(driver.RunGenerators(wrongTargets).GetRunResult().Results.Single().Exception);
    }

    [Fact]
    public static async Task TestDiagnostics()
    {
        var fixture = await Fixture.Compile("diag");

        var compilationAfterGen = await fixture.RunAndCheckGenerators(
            new SpacetimeDB.Codegen.Type(),
            new SpacetimeDB.Codegen.Module()
        );

        // Unlike in regular tests, we don't expect this compilation to succeed - it's supposed to be full of errors.
        // We already reported the useful ones from the generator, but let's snapshot those emitted by the compiler as well.
        // This way we can notice when they get particularly noisy and improve our codegen for the case of a broken code.
        await fixture.Verify("ExtraCompilationErrors", GetCompilationErrors(compilationAfterGen));

        AssertPublicBoundIsAvailableInRuntime(compilationAfterGen);
        AssertContextOwnership(compilationAfterGen);
        AssertGeneratedCodeDoesNotUseInternalBound(compilationAfterGen);
    }

    // The generator matches outbox columns to receiver parameters with the runtime's
    // snake_case conversion. Expected values come from Rust's `convert_case` 0.6, which names
    // those parameters; one case per word-boundary rule, plus the Unicode cases that need the
    // generator's `Rune` polyfill.
    [Theory]
    [InlineData("PlayerName", "player_name")]
    [InlineData("player_name", "player_name")]
    [InlineData("HTTPServer", "http_server")]
    [InlineData("Field1Value", "field_1_value")]
    [InlineData("__double__under", "double_under")]
    [InlineData("kebab-case name", "kebab_case_name")]
    [InlineData("İstanbulCity", "i̇stanbul_city")]
    [InlineData("ODYSSEUSΣ", "odysseusς")]
    [InlineData("\U00010400\U00010428Deseret", "\U00010428\U00010428_deseret")]
    public static void SnakeCaseMatchesConvertCase(string name, string expected) =>
        Assert.Equal(expected, Utils.SnakeCase(name));

    [Fact]
    public static async Task ViewInvalidReturnHighlightsReturnType()
    {
        var fixture = await Fixture.Compile("diag");

        var runResult = fixture.RunGeneratorAndGetResult(new SpacetimeDB.Codegen.Module());

        var method = fixture
            .SampleCompilation.SyntaxTrees.Select(tree => new
            {
                Tree = tree,
                Root = tree.GetRoot(),
            })
            .SelectMany(entry =>
                entry
                    .Root.DescendantNodes()
                    .OfType<MethodDeclarationSyntax>()
                    .Select(method => new
                    {
                        entry.Tree,
                        entry.Root,
                        Method = method,
                    })
            )
            .Single(entry => entry.Method.Identifier.Text == "ViewDefWrongReturn");

        var returnTypeSpan = method.Method.ReturnType.Span;
        var diagnostics = runResult
            .Results.SelectMany(result => result.Diagnostics)
            .Where(d => d.Id == "STDB0024")
            .ToList();
        var diagnostic = diagnostics.FirstOrDefault(d =>
            d.GetMessage().Contains("ViewDefWrongReturn") && d.Location.SourceTree == method.Tree
        );

        Assert.NotNull(diagnostic);

        Assert.Equal(returnTypeSpan, diagnostic!.Location.SourceSpan);

        var returnTypeText = method
            .Root.ToFullString()
            .Substring(returnTypeSpan.Start, returnTypeSpan.Length);
        Assert.Contains("Player", returnTypeText);
    }
}
