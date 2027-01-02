test("the constructor calls an overridden adder even for invalid keys", () => {
    const calls = [];
    class CustomMap extends WeakMap {
        set(key, value) {
            calls.push([key, value]);
        }
    }
    class CustomSet extends WeakSet {
        add(key) {
            calls.push(key);
        }
    }

    const key = {};
    new CustomMap([
        [key, 1],
        [42, 2],
    ]);
    new CustomSet([key, 42]);
    expect(calls).toEqual([[key, 1], [42, 2], key, 42]);
});

test("an invalid key closes the iterator and throws in the adder's realm", () => {
    const other = createRealm();
    for (const [Collection, adder] of [
        [WeakMap, "set"],
        [WeakSet, "add"],
    ]) {
        class Custom extends Collection {
            get [adder]() {
                return other[Collection.name].prototype[adder];
            }
        }

        let closed = false;
        function* entries() {
            try {
                yield Collection === WeakMap ? [{}, 1] : {};
                const invalid = Symbol.for("invalid");
                yield Collection === WeakMap ? [invalid, 2] : invalid;
            } finally {
                closed = true;
            }
        }
        expect(() => new Custom(entries())).toThrow(other.TypeError);
        expect(closed).toBeTrue();
    }
});
