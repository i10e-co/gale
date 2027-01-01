import type { StandardSchemaV1 } from '@standard-schema/spec';
import { schemas } from './order';
import cases from './cases.json';

function check(ok: boolean): void {
  if (!ok) throw new Error('unexpected validation result');
}

// The consumer only depends on the public Standard Schema interface.
async function consume<T extends StandardSchemaV1>(schema: T, input: unknown) {
  const spec = schema['~standard'];
  check(spec.version === 1 && spec.vendor === 'gale');
  return await spec.validate(input);
}

async function main() {
  for (const fixture of cases) {
    const shape = fixture.bounded ? schemas.bounded.input : fixture.choice ? schemas.choice.input : schemas.orders.input;
    const result = shape['~standard'].validate(fixture.input);
    check(result.issues?.[0].code === fixture.code);
    check(JSON.stringify(result.issues?.[0].path) === JSON.stringify(fixture.path));
  }
  check(!(await consume(schemas.renamed.input, { units: 3 })).issues);
  check((await consume(schemas.renamed.input, { count: 3 })).issues?.[0].path?.[0] === 'units');
  const unsupported = schemas.unsupported.input['~standard'].validate('safe');
  check(unsupported.issues?.[0].code === 'schema.unsupported');
  const schema = schemas.orders.input;
  const valid: StandardSchemaV1.InferInput<typeof schema> = { lines: [{ count: 2 }], note: '雪' };
  const output: StandardSchemaV1.InferOutput<typeof schema> = valid;
  // @ts-expect-error Nested field must be a number, not an untyped payload.
  const invalid: typeof output = { lines: [{ count: false }], note: null };
  const success = await consume(schema, valid);
  check(!success.issues && success.value === valid);
  check((await consume(schemas.orders.output, { ...valid, note: null })).issues === undefined);
  const bad = await consume(schema, { ...invalid, lines: [...valid.lines, ...valid.lines, ...invalid.lines] });
  check(JSON.stringify(bad.issues?.[0].path) === '["lines",2,"count"]');
  for (const value of [{ lines: [] }, { ...valid, lines: null }, { ...valid, extra: true },
    { ...valid, lines: [{ count: 2 ** 53 }] }]) {
    check((await consume(schema, value)).issues?.length === 1);
  }
}
main().catch(error => { throw error; });
