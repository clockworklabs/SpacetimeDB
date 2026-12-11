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
  // Each expected value is the output of `convert_case` 0.6 `Case::Snake`,
  // which the server uses to derive names, for the same input.
  test('toSnakeCase and the SnakeCase type both give the server name', () => {
    expectLiteral(toSnakeCase('fooBar'), 'foo_bar');
    expectLiteral(toSnakeCase('FooBar'), 'foo_bar');
    expectLiteral(toSnakeCase('foo_bar'), 'foo_bar');
    expectLiteral(toSnakeCase('foo-bar'), 'foo_bar');
    expectLiteral(toSnakeCase('foo bar'), 'foo_bar');
    expectLiteral(toSnakeCase('foo--bar'), 'foo_bar');
    expectLiteral(toSnakeCase('foo__bar'), 'foo_bar');
    expectLiteral(toSnakeCase('foo-_bar'), 'foo_bar');
    expectLiteral(toSnakeCase('foo_Bar'), 'foo_bar');
    expectLiteral(toSnakeCase('foo-Bar'), 'foo_bar');
    expectLiteral(toSnakeCase('User_Name'), 'user_name');
    expectLiteral(toSnakeCase('someIdentifier-name'), 'some_identifier_name');
    expectLiteral(toSnakeCase('some_Identifier-name'), 'some_identifier_name');
    expectLiteral(toSnakeCase('fooBAR'), 'foo_bar');
    expectLiteral(toSnakeCase('HTTPServer'), 'http_server');
    expectLiteral(toSnakeCase('parseHTTPResponse'), 'parse_http_response');
    expectLiteral(toSnakeCase('XMLHttpRequest'), 'xml_http_request');
    expectLiteral(toSnakeCase('foo2Bar'), 'foo_2_bar');
    expectLiteral(toSnakeCase('foo2bar'), 'foo_2_bar');
    expectLiteral(toSnakeCase('player2'), 'player_2');
    expectLiteral(toSnakeCase('player2Score'), 'player_2_score');
    expectLiteral(toSnakeCase('Player1'), 'player_1');
    expectLiteral(toSnakeCase('v2'), 'v_2');
    expectLiteral(toSnakeCase('ab12CD34ef'), 'ab_12_cd_34_ef');
    expectLiteral(toSnakeCase('A'), 'a');
    expectLiteral(toSnakeCase('a'), 'a');
    expectLiteral(toSnakeCase('aB'), 'a_b');
    expectLiteral(toSnakeCase('AB'), 'ab');
    expectLiteral(toSnakeCase('ABc'), 'a_bc');
    expectLiteral(toSnakeCase('_foo'), 'foo');
    expectLiteral(toSnakeCase('foo_'), 'foo');
    expectLiteral(toSnakeCase('__foo'), 'foo');
    expectLiteral(toSnakeCase('-foo'), 'foo');
    expectLiteral(toSnakeCase('ÉcoleÉ'), 'école_é');
    expectLiteral(toSnakeCase('écoleÉtude'), 'école_étude');
    expectLiteral(toSnakeCase('myTable_v2'), 'my_table_v_2');
    expectLiteral(toSnakeCase('ID'), 'id');
    expectLiteral(toSnakeCase('userID'), 'user_id');
    expectLiteral(toSnakeCase('userId'), 'user_id');
    expectLiteral(toSnakeCase('getHTTP2Stream'), 'get_http_2_stream');
    expectLiteral(toSnakeCase(''), '');
    // Only a space counts as whitespace, as on the server.
    expectLiteral(toSnakeCase('foo\tbar'), 'foo\tbar');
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
