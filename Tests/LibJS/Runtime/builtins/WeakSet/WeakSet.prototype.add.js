test("basic functionality", () => {
    expect(WeakSet.prototype.add).toHaveLength(1);

    const weakSet = new WeakSet([{ a: 1 }, { a: 2 }, { a: 3 }, Symbol("foo")]);
    expect(weakSet.add({ a: 4 })).toBe(weakSet);
    expect(weakSet.add({ a: 1 })).toBe(weakSet);
    expect(weakSet.add(Symbol("bar"))).toBe(weakSet);
});

test("invalid values", () => {
    const weakSet = new WeakSet();
    [-100, Infinity, NaN, "hello", 152n].forEach(value => {
        expect(() => {
            weakSet.add(value);
        }).toThrowWithMessage(TypeError, "cannot be held weakly");
    });
});

const liveKey = Symbol("key");
const set = new WeakSet();
set.add({});
set.add(Symbol("key"));
set.add(liveKey);

runAfterMovingCollection(() => {
    test("only the live key is still in the set after collection", () => {
        expect(getWeakSetSize(set)).toBe(1);
        expect(set.has(liveKey)).toBeTrue();
        expect(set.delete(liveKey)).toBeTrue();
    });
});
