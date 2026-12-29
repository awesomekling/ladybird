// Compiled code computes with the doubles of float typed arrays and DataViews, whose integral values the interpreter
// boxes as int32 values. The results must be the interpreter's for data that is integral at first and then is not, for
// -0, NaN, infinities and elements out of bounds, and for other operands than numbers.

const f = new Float32Array(16);
const d = new Float64Array(16);
const view = new DataView(new ArrayBuffer(64));

function mix(i, j) {
    return f[i] + d[j] * 2 - f[j];
}
function compare(i, j) {
    return (f[i] < d[j] ? 1 : 0) + (f[i] === d[j] ? 2 : 0) + (f[i] >= 1 ? 4 : 0) + (d[i] == j ? 8 : 0);
}
function negate(i) {
    return 1 / -f[i];
}
function update(i) {
    let x = d[i];
    x++;
    ++x;
    x--;
    return x;
}
function merge(i, condition) {
    const x = condition ? f[i] : 0;
    return x + 1;
}
function indexed(i) {
    return f[f[i] + 1];
}
function add(i, y) {
    return f[i] + y;
}
function viewed(i) {
    return view.getFloat32(i, true) + 1;
}
function sum() {
    let result = 0;
    for (let i = 0; i < 16; ++i) result += f[i];
    return result;
}

function show(value) {
    return Object.is(value, -0) ? "-0" : String(value);
}
function round() {
    const results = [];
    for (let i = 0; i < 4; ++i) {
        results.push(negate(i), update(i), merge(i, i & 1), indexed(i), add(i, 3), viewed(i * 4), sum());
        for (let j = 0; j < 4; ++j) results.push(mix(i, j), compare(i, j));
    }
    return results.map(show).join();
}
function runRounds(label) {
    const first = round();
    for (let i = 0; i < 300; ++i) {
        const results = round();
        if (results !== first) throw new Error(`${label}: ${results} is not ${first}`);
    }
    for (const part of first.match(/.{1,100}/g)) console.log(label, part);
}

for (let i = 0; i < 16; ++i) {
    f[i] = i & 3;
    d[i] = i & 1;
}
runRounds("integral");

f[1] = 0.5;
f[2] = 4e9;
f[3] = NaN;
d[1] = Infinity;
d[2] = -0;
view.setFloat32(4, 1.25, true);
runRounds("fractional");

const object = {
    valueOf() {
        return 7;
    },
};
console.log([add(1, "x"), add(1, object), add(1, undefined), add(1, null), add(99, 1), mix(99, 1)].map(show).join());
try {
    add(1, 1n);
} catch (error) {
    console.log(error.name);
}

// Observe the bits of constant stores, including the sign of zero and the rounding to single precision.
function storeConstants(i) {
    f[i] = -0;
    f[i + 1] = 0.1;
    f[i + 2] = 1e-45;
    f[i + 3] = NaN;
    d[i] = 0;
    d[i + 1] = -0;
    d[i + 2] = 0.1;
}
for (let i = 0; i < 500; ++i) storeConstants(i & 7);
f.fill(1);
d.fill(1);
storeConstants(0);
console.log(new Uint32Array(f.buffer, 0, 4).join(), new Uint32Array(d.buffer, 0, 6).join());
