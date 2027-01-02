test("copies keep insertion order and own their entries and index", () => {
    for (const [count, withHoles] of [
        [6, false],
        [6, true],
        [32, false],
        [256, true],
    ]) {
        const keys = Array.from({ length: count }, (_, i) => ({ i }));
        const map = new Map(keys.map(key => [key, { key }]));
        const set = new Set(keys);
        if (withHoles) {
            for (let i = 1; i < count; i += 3) {
                map.delete(keys[i]);
                set.delete(keys[i]);
            }
        }

        const expected = [...map.keys()];
        const copy = new Map(map);
        const sets = [
            new Set(set),
            set.union(new Set()),
            set.difference(new Set()),
            set.symmetricDifference(new Set()),
        ];
        const firstValue = map.get(keys[0]);
        map.clear();
        set.clear();
        gc();

        expect(copy.get(keys[0])).toBe(firstValue);
        expect([...copy.keys()]).toEqual(expected);
        for (const key of expected) expect(copy.get(key).key).toBe(key);
        for (const other of sets) {
            expect([...other]).toEqual(expected);
            for (const key of expected) expect(other.delete(key)).toBeTrue();
            other.add(keys[0]);
            expect([...other]).toEqual([keys[0]]);
        }
    }
});

test("construction consumes only the remaining entries after compaction", () => {
    const keys = Array.from({ length: 32 }, (_, i) => i);
    const map = new Map(keys.map(key => [key, -key]));
    const set = new Set(keys);
    const entries = map.entries();
    const values = set.values();
    for (let i = 0; i < 24; ++i) {
        entries.next();
        values.next();
    }
    for (let i = 0; i < 20; ++i) {
        map.delete(i);
        set.delete(i);
    }

    expect([...new Map(entries)]).toEqual(keys.slice(24).map(key => [key, -key]));
    expect([...new Set(values)]).toEqual(keys.slice(24));
    map.set(42, 42);
    set.add(42);
    expect(entries.next().done).toBeTrue();
    expect(values.next().done).toBeTrue();
});

test("the adder getter can insert entries and start an iterator", () => {
    let iterator;
    class CustomMap extends Map {
        get set() {
            super.set("first", 1);
            iterator = this.keys();
            iterator.next();
            this.clear();
            super.set("second", 2);
            return super.set;
        }
    }

    const source = new Map([["third", 3]]);
    const copy = new CustomMap(source);
    expect([...copy.keys()]).toEqual(["second", "third"]);
    expect([...iterator]).toEqual(["second", "third"]);

    class CustomSet extends Set {
        get add() {
            super.add(0);
            return super.add;
        }
    }
    expect([...new CustomSet(new Set([1, 2]))]).toEqual([0, 1, 2]);
});

test("construction gets the new target's prototype before looking up the adder", () => {
    for (const [Collection, adder] of [
        [Map, "set"],
        [Set, "add"],
        [WeakMap, "set"],
        [WeakSet, "add"],
    ]) {
        const log = [];
        const prototype = {
            get [adder]() {
                log.push(adder);
                return Collection.prototype[adder];
            },
        };
        const newTarget = new Proxy(function () {}, {
            get(target, key) {
                log.push(key);
                return prototype;
            },
        });
        const source = adder === "set" ? new Map() : new Set();
        const copy = Reflect.construct(Collection, [source], newTarget);
        expect(Object.getPrototypeOf(copy)).toBe(prototype);
        expect(log).toEqual(["prototype", adder]);
    }
});

test("construction respects the iterator kind and overrides", () => {
    const map = new Map([["a", ["b", 1]]]);
    expect([...new Map(map.values())]).toEqual([["b", 1]]);
    const set = new Set([1, 2]);
    expect([...new Set(set.entries())]).toEqual([
        [1, 1],
        [2, 2],
    ]);

    map[Symbol.iterator] = function* () {
        yield ["c", 2];
    };
    expect([...new Map(map)]).toEqual([["c", 2]]);
    const iterator = set.values();
    iterator.next = () => ({ done: true });
    expect(new Set(iterator).size).toBe(0);
});
