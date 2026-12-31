import type { ConnectionId } from './connection_id.ts';
import type { Identity } from './identity.ts';
import type { ScheduleAt } from './schedule_at.ts';
import type { TimeDuration } from './time_duration.ts';
import type { Timestamp } from './timestamp.ts';
import type { Uuid } from './uuid.ts';

type DoNotPrettify =
  | Identity
  | ConnectionId
  | Timestamp
  | TimeDuration
  | ScheduleAt
  | Uuid;

type Primitive = string | number | boolean | bigint | symbol | null | undefined;

/**
 * Utility to make TS show cleaner types by flattening intersections.
 *
 * Primitives pass through unchanged. A branded primitive (`string & Brand`)
 * is an object type, but mapping it yields a structural record of `String`'s
 * members that no longer satisfies `string`. The outer `object` check keeps a
 * generic `Prettify<T>` spreadable. It tests an inferred copy of `T`: testing
 * `T` itself resolves a branded primitive to `never`.
 */
export type Prettify<T> = T extends infer O extends object
  ? O extends DoNotPrettify | Primitive
    ? T
    : { [K in keyof T]: T[K] } & {}
  : T;

/**
 * Helper function to sets a field in an object
 */
export type SetField<T, F extends string, V> = Prettify<
  Omit<T, F> & { [K in F]: V }
>;

/**
 * Sets a field in an object
 * @param x The original object
 * @param t The object containing the field to set
 * @returns A new object with the field set
 */
export function set<T, F extends string, V>(
  x: T,
  t: { [k in F]: V }
): SetField<T, F, V> {
  return { ...x, ...t } as SetField<T, F, V>;
}

/**
 * Helper to extract the value types from an object type
 */
export type Values<T> = T[keyof T];

/**
 * A helper type to collapse a tuple into a single type if it has only one element.
 */
export type CollapseTuple<A extends any[]> = A extends [infer T] ? T : A;

/**
 * Conditional-type helper for distinguishing a single type from a union.
 */
export type IsUnion<T, U = T> = [T] extends [never]
  ? false
  : T extends any
    ? [U] extends [T]
      ? false
      : true
    : false;

/**
 * True when an object type has exactly one known key.
 *
 * If keys widen to plain `string`, the exact count is no longer knowable, so
 * treat it as valid and let narrower call sites or runtime checks handle it.
 */
export type HasExactlyOneKnownKey<T> = [keyof T] extends [never]
  ? false
  : string extends keyof T
    ? true
    : IsUnion<keyof T> extends true
      ? false
      : true;

type CamelCaseImpl<S extends string> = S extends `${infer Head}_${infer Tail}`
  ? `${Head}${Capitalize<CamelCaseImpl<Tail>>}`
  : S extends `${infer Head}-${infer Tail}`
    ? `${Head}${Capitalize<CamelCaseImpl<Tail>>}`
    : S;

/**
 * Convert "Some_identifier-name" -> "someIdentifierName"
 * - No spaces; allowed separators: "_" and "-"
 * - Normalizes the *first* character to lowercase (e.g. "User_Name" -> "userName")
 */
export type CamelCase<S extends string> = Uncapitalize<CamelCaseImpl<S>>;

type AccessorTail<
  K extends string,
  H extends string,
> = K extends `${H}.${infer R}` ? R : never;

type DottedHead<K extends string> = K extends `${infer H}.${string}`
  ? H
  : never;
type PlainKey<K extends string> = K extends `${string}.${string}` ? never : K;

/**
 * Splits dotted keys into nested objects: `{ 'a.b': X, c: Y }` becomes `{ a: { b: X }, c: Y }`.
 * Plain keys go through `Pick`, which keeps each property's declaration and so its doc comment.
 */
export type NestAccessors<T extends Record<string, unknown>> = Readonly<
  Pick<T, PlainKey<keyof T & string>>
> & {
  readonly [H in DottedHead<keyof T & string>]: NestAccessors<{
    [K in keyof T & string as AccessorTail<K, H>]: T[K];
  }>;
};

type Digit = '0' | '1' | '2' | '3' | '4' | '5' | '6' | '7' | '8' | '9';
type SnakeSeparator = '_' | '-' | ' ';
type CharKind<C extends string> = C extends Digit
  ? 'digit'
  : Uppercase<C> extends Lowercase<C>
    ? 'other'
    : C extends Uppercase<C>
      ? 'upper'
      : 'lower';
type FirstChar<S extends string> = S extends `${infer C}${string}` ? C : '';
// A new word starts at `C` when the characters around it are one of these.
type StartsWord<Prev extends string, C extends string, Next extends string> = [
  CharKind<Prev>,
  CharKind<C>,
] extends
  | ['lower', 'upper']
  | ['upper', 'digit']
  | ['digit', 'upper']
  | ['digit', 'lower']
  | ['lower', 'digit']
  ? true
  : [CharKind<Prev>, CharKind<C>, CharKind<Next>] extends [
        'upper',
        'upper',
        'lower',
      ]
    ? true
    : false;
type AppendWord<Out extends string, Word extends string> = Word extends ''
  ? Out
  : Out extends ''
    ? Word
    : `${Out}_${Word}`;
type SnakeCaseImpl<
  S extends string,
  Prev extends string,
  Out extends string,
  Word extends string,
> = S extends `${infer C}${infer Tail}`
  ? C extends SnakeSeparator
    ? SnakeCaseImpl<Tail, C, AppendWord<Out, Word>, ''>
    : StartsWord<Prev, C, FirstChar<Tail>> extends true
      ? SnakeCaseImpl<Tail, C, AppendWord<Out, Word>, Lowercase<C>>
      : SnakeCaseImpl<Tail, C, Out, `${Word}${Lowercase<C>}`>
  : AppendWord<Out, Word>;

/**
 * The type of `toSnakeCase(s)`: the name the server derives for an accessor
 * under the snake-case policy, e.g. "parseHTTPResponse2" becomes
 * "parse_http_response_2". See `toSnakeCase` for the rule.
 */
export type SnakeCase<S extends string> = string extends S
  ? Lowercase<S>
  : SnakeCaseImpl<S, '', '', ''>;

type PascalCaseImpl<S extends string> = S extends `${infer Head}_${infer Tail}`
  ? `${Capitalize<Head>}${PascalCaseImpl<Tail>}`
  : S extends `${infer Head}-${infer Tail}`
    ? `${Capitalize<Head>}${PascalCaseImpl<Tail>}`
    : Capitalize<S>;

/**
 * Convert "some_identifier-name" -> "SomeIdentifierName"
 * - No spaces; allowed separators: "_" and "-"
 * - Normalizes the *first* character to uppercase (e.g. "user_name" -> "UserName")
 */
export type PascalCase<S extends string> = PascalCaseImpl<S>;

/**
 * Check if a metadata type has fields that are incompatible with default values.
 * Default values cannot be combined with isPrimaryKey, isUnique, or isAutoIncrement.
 */
export type HasDefaultIncompatibleFields<M> = M extends {
  isPrimaryKey: true;
}
  ? true
  : M extends { isUnique: true }
    ? true
    : M extends { isAutoIncrement: true }
      ? true
      : false;

/**
 * Check if a metadata type has a default value set.
 */
export type HasDefaultValue<M> = M extends { defaultValue: any } ? true : false;

/**
 * Validate that a column's metadata doesn't have invalid combinations.
 * Returns the metadata type if valid, or an error type if invalid.
 */
export type ValidateColumnMetadata<M> =
  HasDefaultValue<M> extends true
    ? HasDefaultIncompatibleFields<M> extends true
      ? InvalidColumnMetadata<'default() cannot be combined with primaryKey(), unique(), or autoInc()'>
      : M
    : M;

/**
 * Error type for invalid column metadata combinations.
 * This type is designed to cause a compile-time error with a descriptive message.
 */
export type InvalidColumnMetadata<Message extends string> = {
  __error: Message;
  __brand: 'InvalidColumnMetadata';
};
