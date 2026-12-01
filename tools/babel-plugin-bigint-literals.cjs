// Babel plugin: rewrite BigInt literals (`123n`, `0xffn`, `1_000n`) into `BigInt("123")` calls.
//
// The GAS runtime (V8) has native BigInt, but the syntax check GAS runs when a script is saved / `clasp push`ed
// rejects the literal syntax ("Syntax error: ParseError: Unexpected token ILLEGAL"). Calls to the global
// `BigInt` are plain ES5 syntax and evaluate to the same native BigInt, so arithmetic stays native.
// (tools/test_bigint_boundary.cjs fails the build check if a literal survives in dist/main.js.)
"use strict";

module.exports = function bigintLiterals({ types: t }) {
  return {
    name: "bigint-literals-to-calls",
    visitor: {
      BigIntLiteral(path) {
        const digits = String(path.node.value).replace(/_/g, "");
        path.replaceWith(t.callExpression(t.identifier("BigInt"), [t.stringLiteral(digits)]));
      },
    },
  };
};
