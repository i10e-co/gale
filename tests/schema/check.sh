#!/bin/sh
# Test the consumer against the public interface, not the generator's local type.
set -eu
cd "$(dirname "$0")/../.."
mkdir -p target/schema
npm install --prefix target/schema --ignore-scripts --no-audit --no-fund --no-save @standard-schema/spec@1.1.0 typescript@5.9.3
"${GLC:-target/release/glc}" run tests/schema/client.gl >target/schema/order.ts
cp tests/schema/cases.json tests/schema/consumer.ts target/schema/
target/schema/node_modules/.bin/tsc --target es2022 --module commonjs --strict --resolveJsonModule --esModuleInterop target/schema/consumer.ts
node target/schema/consumer.js
