import { describe, expect, test } from 'vitest';
import { toSnakeCase } from '../src/lib/util';

type IsUnion<T, U = T> = T extends unknown
  ? [U] extends [T]
    ? false
    : true
  : never;

/**
 * Checks one expected literal twice: the compiler checks it against the type
 * of `actual`, and the test checks it against the value. Refuses an `actual`
 * whose type is `string` or a union, which would accept more than one value.
 */
function expectLiteral<T extends string>(
  actual: T,
  expected: string extends T
    ? never
    : IsUnion<T> extends true
      ? never
      : NoInfer<T>
) {
  expect(actual).toBe(expected);
}

describe('toSnakeCase', () => {
  test('the SnakeCase type gives the value toSnakeCase returns', () => {
    expectLiteral(toSnakeCase('fooBar'), 'foo_bar');
    expectLiteral(toSnakeCase('foo_bar'), 'foo_bar');
    expectLiteral(toSnakeCase('someIdentifier-name'), 'some_identifier_name');
    // A capital always gets an underscore before it, even at the start or
    // after a separator.
    expectLiteral(toSnakeCase('FooBar'), '_foo_bar');
    expectLiteral(toSnakeCase('User_Name'), '_user__name');
    expectLiteral(toSnakeCase('foo-Bar'), 'foo__bar');
    expectLiteral(toSnakeCase('fooBAR'), 'foo_b_a_r');
    expectLiteral(toSnakeCase('foo2Bar'), 'foo2_bar');
    // A run of dashes and whitespace is one underscore.
    expectLiteral(toSnakeCase('foo-bar'), 'foo_bar');
    expectLiteral(toSnakeCase('foo--bar'), 'foo_bar');
    expectLiteral(toSnakeCase('foo bar'), 'foo_bar');
    expectLiteral(toSnakeCase('foo - \tbar'), 'foo_bar');
    expectLiteral(toSnakeCase('foo-_bar'), 'foo__bar');
    // Only ASCII capitals get an underscore.
    expectLiteral(toSnakeCase('\u00c9cole\u00c9'), '\u00e9cole\u00e9');
    expectLiteral(toSnakeCase('a'), 'a');
    expectLiteral(toSnakeCase(''), '');
  });

  test('expectLiteral accepts only a single literal type', () => {
    const either = Math.random() < 2 ? 'a' : 'b';
    // @ts-expect-error a union type is not one literal
    expectLiteral(either, 'a');
    const wide: string = 'a';
    // @ts-expect-error `string` is not one literal
    expectLiteral(wide, 'a');
  });
});
