test("constructor properties", () => {
    expect(Map).toHaveLength(0);
    expect(Map.name).toBe("Map");
});

test("an entry getter sees the preceding pairs and can extend the input", () => {
    let map;
    class CustomMap extends Map {
        get set() {
            map = this;
            super.set("first", 1);
            return super.set;
        }
    }

    let calls = 0;
    const pairs = [
        [-0, 2],
        ["first", 3],
        {
            get 0() {
                ++calls;
                expect([...map]).toEqual([
                    ["first", 3],
                    [0, 2],
                ]);
                pairs.push(["last", 5]);
                return "middle";
            },
            1: 4,
        },
    ];
    expect([...new CustomMap(pairs)]).toEqual([
        ["first", 3],
        [0, 2],
        ["middle", 4],
        ["last", 5],
    ]);
    expect(calls).toBe(1);
});

test("a bad entry closes the array iterator after that entry", () => {
    const prototype = Object.getPrototypeOf([][Symbol.iterator]());
    let next;
    prototype.return = function () {
        next = this.next();
        return {};
    };
    try {
        expect(() => new Map([[1, 2], null, [3, 4]])).toThrow(TypeError);
    } finally {
        delete prototype.return;
    }
    expect(next).toEqual({ value: [3, 4], done: false });
});

describe("errors", () => {
    test("invalid array iterators", () => {
        [-100, Infinity, NaN, {}, 152n].forEach(value => {
            expect(() => {
                new Map(value);
            }).toThrowWithMessage(TypeError, "is not iterable");
        });
    });
    test("invalid iterator entries", () => {
        expect(() => {
            new Map([1, 2, 3]);
        }).toThrowWithMessage(TypeError, "Iterator value 1 is not an object");
    });
    test("called without new", () => {
        expect(() => {
            Map();
        }).toThrowWithMessage(TypeError, "Map constructor must be called with 'new'");
    });
});

describe("normal behavior", () => {
    test("typeof", () => {
        expect(typeof new Map()).toBe("object");
    });

    test("constructor with single entries array argument", () => {
        var a = new Map([
            ["a", 0],
            ["b", 1],
            ["c", 2],
        ]);
        expect(a instanceof Map).toBeTrue();
        expect(a).toHaveSize(3);
        var seen = [false, false, false];
        a.forEach(v => {
            seen[v] = true;
        });
        expect(seen[0] && seen[1] && seen[2]);
    });
});
