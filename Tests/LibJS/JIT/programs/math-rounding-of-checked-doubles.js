const doubles = new Float64Array(1);
function floored(a) {
    for (let i = 0; i < 3; i++) doubles[0] = Math.floor(+Math.abs(a));
    return doubles[0];
}
function ceiled(a) {
    for (let i = 0; i < 3; i++) doubles[0] = Math.ceil(+Math.abs(a));
    return doubles[0];
}
function rounded(a) {
    for (let i = 0; i < 3; i++) doubles[0] = Math.round(+Math.abs(a));
    return doubles[0];
}
function truncated(a) {
    for (let i = 0; i < 3; i++) doubles[0] = Math.trunc(+Math.abs(a));
    return doubles[0];
}
for (let i = 0; i < 2000; i++) {
    floored(i & 7);
    ceiled(i & 7);
    rounded(i & 7);
    truncated(i & 7);
}
print(
    floored(0.5),
    ceiled(0.5),
    rounded(2.5),
    floored(3),
    ceiled(-1.5),
    rounded(-0.6),
    truncated(-2.5),
    truncated(7.9)
);

// Math.round breaks ties towards +Infinity. Uint8ClampedArray breaks them towards even.
const bytes = new Uint8ClampedArray(1);
function roundBoth(x) {
    doubles[0] = Math.round(x);
    bytes[0] = x;
}
for (let i = 0; i < 2000; ++i) roundBoth(i / 8);
for (const x of [
    -Infinity,
    -2.5,
    -1.5,
    -0.5000000000000001,
    -0.5,
    -Number.MIN_VALUE,
    -0,
    0,
    0.49999999999999994,
    0.5,
    1.5,
    2.5,
    254.5,
    255.5,
    2 ** 52 - 0.5,
    Infinity,
    NaN,
]) {
    roundBoth(x);
    print(x, doubles[0], Object.is(doubles[0], -0), bytes[0]);
}

// Boxing and checking a rounded value must distinguish the two zeros
// and the smallest int32 from an out-of-range conversion.
function truncateAndIndex(x) {
    const n = Math.trunc(x);
    return [n, n % 17];
}
for (let i = 0; i < 2000; ++i) truncateAndIndex(i + 0.25);
for (const x of [-2147483648.5, 0.25, -0.25, 2147483648, -2147483649, NaN, -Infinity, Infinity]) {
    const [n, index] = truncateAndIndex(x);
    print(n, Object.is(n, -0), index, Object.is(index, -0));
}
