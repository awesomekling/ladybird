// Typed arrays keep their elements in the buffers they view, apart from the elements of other objects. Loops that
// store elements of one kind may keep loads of the other kind out of the loop, but never loads that a store or a call
// in the loop may change.

function compiled(f, ...warmupArguments) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(...warmupArguments);
    expect(jit.compile(f)).toBe(jit.enabled);
    return f;
}

const sumWhileStoring = new Function(
    "reader",
    "writer",
    "count",
    `let sum = 0;
    for (let i = 0; i < count; ++i) {
        sum += reader[0];
        writer[0] = i;
    }
    return sum;`
);

test("loops see stores through another typed array over the same buffer", () => {
    const loop = compiled(sumWhileStoring, new Int32Array(4), new Int32Array(4), 10);
    const buffer = new ArrayBuffer(16);
    expect(loop(new Int32Array(buffer), new Int32Array(buffer), 10)).toBe(36);
    expect(loop(new Int32Array(buffer, 4), new Int32Array(buffer, 4), 5)).toBe(6);
    // A typed array of another element type over the same buffer.
    const bytes = new Uint8Array(buffer);
    bytes.fill(0);
    expect(loop(bytes, new Uint32Array(buffer), 10)).toBe(36);
});

test("loops see stores of typed arrays through typed arrays of other element types", () => {
    const loop = compiled(sumWhileStoring, new Float64Array(4), new Uint8Array(4), 10);
    const buffer = new ArrayBuffer(16);
    // The stores write the low byte of the double, which makes it a multiple of the smallest denormal.
    expect(loop(new Float64Array(buffer), new Uint8Array(buffer), 4)).toBe(3 * Number.MIN_VALUE);
});

test("loops that store array elements see the elements of typed arrays, and the other way around", () => {
    const loop = compiled(
        new Function(
            "typed",
            "array",
            "count",
            `let sum = 0;
            for (let i = 0; i < count; ++i) {
                sum += typed[0] * 1000 + array[0];
                array[0] = i;
                typed[0] = i + 1;
            }
            return sum;`
        ),
        new Int32Array(1),
        [0],
        10
    );
    // Iteration i reads typed[0] = i and array[0] = i - 1 (both 0 at first).
    let expected = 0;
    for (let i = 0; i < 6; ++i) expected += i * 1000 + Math.max(i - 1, 0);
    expect(loop(new Int32Array(1), [0], 6)).toBe(expected);
    expect(jit.exitCount(loop)).toBe(0);
});

test("one site that alternates between a typed array and an array sees the stores of each", () => {
    const loop = compiled(
        new Function(
            "objects",
            "count",
            `for (let i = 0; i < count; ++i) {
                const object = objects[i & 1];
                object[0] = object[0] + objects[(i + 1) & 1][0] + 1;
            }
            return objects[0][0] * 1000 + objects[1][0];`
        ),
        [new Float64Array(1), [0]],
        6
    );
    // Each step adds the other element plus one: 1, 2, 4, 7, 12, 20.
    expect(loop([new Float64Array(1), [0]], 6)).toBe(12020);
    expect(loop([[0], new Int32Array(1)], 6)).toBe(12020);
});

test("loops that read a typed array see a callee detach its buffer", () => {
    const array = new Int32Array([5, 6]);
    let detachAt = -1;
    const callback = i => {
        if (i === detachAt) array.buffer.transfer();
    };
    jit.neverCompile(callback);
    const loop = compiled(
        new Function(
            "array",
            "callback",
            "count",
            `let sum = 0;
            for (let i = 0; i < count; ++i) {
                const value = array[1];
                sum += value === undefined ? 100 : value;
                callback(i);
            }
            return [sum, array.length];`
        ),
        array,
        callback,
        5
    );
    detachAt = 1;
    expect(loop(array, callback, 4)).toEqual([212, 0]);
});

test("loops that read a typed array see a callee shrink or grow its buffer", () => {
    const buffer = new ArrayBuffer(16, { maxByteLength: 32 });
    const array = new Int32Array(buffer);
    array.fill(7);
    let resizeAt = -1;
    let newByteLength = 16;
    const callback = i => {
        if (i === resizeAt) buffer.resize(newByteLength);
    };
    jit.neverCompile(callback);
    const loop = compiled(
        new Function(
            "array",
            "callback",
            "count",
            `let sum = 0;
            for (let i = 0; i < count; ++i) {
                const value = array[3];
                sum += value === undefined ? 100 : value;
                array[3] = 7;
                callback(i);
            }
            return [sum, array.length];`
        ),
        array,
        callback,
        5
    );
    resizeAt = 1;
    newByteLength = 8;
    expect(loop(array, callback, 4)).toEqual([214, 2]);
    newByteLength = 32;
    resizeAt = 0;
    // The grown elements read 0 until the loop stores one.
    expect(loop(array, callback, 3)).toEqual([107, 8]);
});
