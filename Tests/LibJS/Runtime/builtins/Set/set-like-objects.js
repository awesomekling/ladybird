test("set operations use the has method captured before reading keys", () => {
    const set = new Set([1, 2]);
    for (const other of [
        new Set([2, 3]),
        new Map([
            [2, "a"],
            [3, "b"],
        ]),
    ]) {
        Object.defineProperty(other, "keys", {
            get() {
                this.has = () => true;
                return Set.prototype.keys;
            },
        });
        expect([...set.intersection(other)]).toEqual([2]);
        expect(set.isSubsetOf(other)).toBeTrue();
    }
});

test("a borrowed has method still checks its receiver when called", () => {
    const set = new Set([1]);
    const map = new Map([[1, 2]]);
    map.has = Set.prototype.has;
    expect(() => set.isDisjointFrom(map)).toThrow(TypeError);
    expect([...set.union(map)]).toEqual([1]);
});

test("difference visits every key when deletions compact the result", () => {
    const keys = Array.from({ length: 128 }, (_, i) => i);
    const set = new Set(keys);
    const visited = [];
    const other = new Set(keys);
    other.has = key => {
        visited.push(key);
        return key % 32 !== 0;
    };
    expect([...set.difference(other)]).toEqual([0, 32, 64, 96]);
    expect(visited).toEqual(keys);
});

test("set-like keys can contain negative zero and duplicates", () => {
    const other = {
        size: 2,
        has: () => false,
        *keys() {
            yield -0;
            yield 3;
            yield 3;
            yield 0;
        },
    };
    const set = new Set([0, 1, 2]);
    expect(set.isDisjointFrom(other)).toBeFalse();
    expect(set.isSupersetOf(other)).toBeFalse();
    expect([...set.intersection(other)]).toEqual([0]);
    expect([...set.symmetricDifference(other)]).toEqual([1, 2, 3]);
});

test("isSupersetOf closes the keys iterator at the first missing key", () => {
    const keys = new Map([
        [1, 0],
        [2, 0],
        [3, 0],
    ]).keys();
    let closed = false;
    keys.return = () => {
        closed = true;
        return {};
    };
    const other = { size: 1, has: () => true, keys: () => keys };
    expect(new Set([1]).isSupersetOf(other)).toBeFalse();
    expect(closed).toBeTrue();
    expect(keys.next().value).toBe(3);
});
