import { type UntypedSchemaDef } from '../lib/schema';
import type { UntypedTableSchema } from '../lib/table_schema';
import { hostBackend } from './backend';
import type { DbView, ReadonlyDbView } from './db_view';
import { makeTableView } from './runtime';
import {
  exportContext,
  processSchemaEntries,
  registerExport,
  Schema,
  SchemaInner,
  type ModuleExport,
  type SchemaDefForEntries,
} from './schema';

export type MigrationFn<
  S extends UntypedSchemaDef = UntypedSchemaDef,
  Dropped extends UntypedSchemaDef = UntypedSchemaDef,
> = (ctx: MigrationContext<S, Dropped>) => void;

export interface MigrationContext<
  S extends UntypedSchemaDef = UntypedSchemaDef,
  Dropped extends UntypedSchemaDef = UntypedSchemaDef,
> {
  readonly db: DbView<S>;
  readonly dropped: ReadonlyDbView<Dropped>;
}

export class MigrationContextImpl<
  S extends UntypedSchemaDef = UntypedSchemaDef,
  Dropped extends UntypedSchemaDef = UntypedSchemaDef,
> implements MigrationContext<S, Dropped>
{
  #dbView: DbView<S>;
  #dropped: ReadonlyDbView<Dropped>;

  constructor(dbView: DbView<S>, dropped: DroppedSchema<Dropped>) {
    this.#dbView = dbView;
    const rootTables = Object.values(dropped.schemaType.tables).map(table => [
      table.accessorName,
      makeTableView(
        dropped.typespace,
        table.tableDef,
        hostBackend,
        '',
        table.isOutbox
      ),
    ]);
    this.#dropped = Object.freeze(
      Object.fromEntries(rootTables)
    ) as ReadonlyDbView<Dropped>;
  }

  get db() {
    return this.#dbView;
  }

  get dropped() {
    return this.#dropped;
  }
}

export function droppedSchema<
  const H extends Record<string, UntypedTableSchema>,
>(hash: bigint, entries: H): DroppedSchema<SchemaDefForEntries<H>> {
  const hashTrunc = BigInt.asUintN(256, hash);
  if (hashTrunc !== hash)
    throw new RangeError('passed bigint is too large to be a hash');
  const inner = new SchemaInner<SchemaDefForEntries<H>>(ctx => {
    const tables = processSchemaEntries(entries, ctx);
    return { tables } as SchemaDefForEntries<H>;
  });
  return new DroppedSchema(inner, hash);
}

export class DroppedSchema<S extends UntypedSchemaDef> extends Schema<S> {
  public readonly hash: bigint;
  constructor(ctx: SchemaInner<S>, hash: bigint) {
    super(ctx);
    this.hash = hash;
  }
}

export interface MigrationExport<
  S extends UntypedSchemaDef,
  Dropped extends UntypedSchemaDef,
> extends MigrationFn<S, Dropped>,
    ModuleExport {}

export function makeMigrationExport<
  S extends UntypedSchemaDef,
  Dropped extends UntypedSchemaDef,
>(
  ctx: SchemaInner,
  dropped: DroppedSchema<Dropped>,
  fn: MigrationFn<S, Dropped>
): MigrationExport<S, Dropped> {
  const migrationExport: MigrationExport<S, Dropped> = (...args) => fn(...args);
  migrationExport[exportContext] = ctx;
  migrationExport[registerExport] = ctx => {
    registerMigration(ctx, dropped, fn);
  };

  return migrationExport;
}

export function registerMigration<
  S extends UntypedSchemaDef,
  Dropped extends UntypedSchemaDef,
>(
  ctx: SchemaInner,
  dropped: DroppedSchema<Dropped>,
  fn: MigrationFn<S, Dropped>
) {
  ctx.moduleDef.migrations.push({
    schemaHash: dropped.hash,
    name: 'migration_' + dropped.hash.toString(16).padStart(64, '0'),
    dropped: dropped.buildRawModuleDefV10({}),
  });
  ctx.migrations.push([fn as MigrationFn, dropped]);
}
