// Filling a hole of holey elements may grow them, make them packed or make them a dictionary, but it leaves packed
// elements as they are. Loops that fill holes may keep what they know of packed elements out of the loop, but must see
// every change of the holey ones.

function compiled(f, ...warmupArguments) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) f(...warmupArguments.map(argument => argument()));
    expect(jit.compile(f)).toBe(jit.enabled);
    return f;
}

test("loops that fill holes read packed arrays", () => {
    const loop = compiled(
        new Function(
            "source",
            "target",
            "count",
            `let sum = 0;
            for (let i = 0; i < count; ++i) {
                sum += source[i] + source.length;
                target[i] = source[i] * 2;
            }
            return sum;`
        ),
        () => [1, 2, 3, 4],
        () => new Array(4),
        () => 4
    );
    const target = new Array(5);
    expect(loop([1, 2, 3, 4, 5], target, 5)).toBe(40);
    expect(target).toEqual([2, 4, 6, 8, 10]);
    expect(jit.exitCount(loop)).toBe(0);
});

test("loops that fill the holes of an array they also read see it become packed", () => {
    const loop = compiled(
        new Function(
            "source",
            "target",
            "count",
            `let sum = 0;
            for (let i = 0; i < count; ++i) {
                target[i] = i + 10;
                sum += source[i] + source.length;
            }
            return sum;`
        ),
        () => [1, 2, 3, 4],
        () => new Array(4),
        () => 4
    );
    const array = new Array(4);
    expect(loop(array, array, 4)).toBe(10 + 11 + 12 + 13 + 4 * 4);
    expect(array).toEqual([10, 11, 12, 13]);
});

test("loops that fill holes see the elements become a dictionary", () => {
    const loop = compiled(
        new Function(
            "array",
            "indices",
            `let sum = 0;
            for (let i = 0; i < indices.length; ++i) {
                const index = indices[i];
                array[index] = i + 1;
                sum += array[0] + array[index] * 100 + array.length;
            }
            return sum;`
        ),
        () => {
            const array = new Array(8);
            array[0] = 1;
            return array;
        },
        () => [1, 2, 3, 4]
    );
    const array = [];
    array.length = 100000;
    array[0] = 1;
    // Stores far past the room of the storage make the elements a dictionary.
    expect(loop(array, [1, 50000, 2, 99999])).toBe(1000 + 4 * 1 + 4 * 100000);
    expect(array[50000]).toBe(2);
    expect(array[99999]).toBe(4);
    expect(array.length).toBe(100000);
    expect(Object.keys(array)).toEqual(["0", "1", "2", "50000", "99999"]);
});

test("loops that fill holes see holey elements grow", () => {
    const loop = compiled(
        new Function(
            "array",
            "count",
            `let sum = 0;
            for (let i = count - 1; i >= 0; --i) {
                array[i] = i;
                sum += array[i] + array[count - 1];
            }
            return sum;`
        ),
        () => new Array(8),
        () => 8
    );
    const array = new Array(64);
    let expected = 0;
    for (let i = 63; i >= 0; --i) expected += i + 63;
    expect(loop(array, 64)).toBe(expected);
    expect(array.length).toBe(64);
    expect(array[0]).toBe(0);
    expect(array[63]).toBe(63);
});
