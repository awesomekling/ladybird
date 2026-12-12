test("length is 1", () => {
    expect(Array.prototype.map).toHaveLength(1);
});

describe("errors", () => {
    test("callback must be a function", () => {
        expect(() => {
            [].map(undefined);
        }).toThrowWithMessage(TypeError, "undefined is not a function");
    });
});

describe("normal behavior", () => {
    test("never calls callback with empty array", () => {
        var callbackCalled = 0;
        expect(
            [].map(() => {
                callbackCalled++;
            })
        ).toEqual([]);
        expect(callbackCalled).toBe(0);
    });

    test("calls callback once for every item", () => {
        var callbackCalled = 0;
        expect(
            [1, 2, 3].map(() => {
                callbackCalled++;
            })
        ).toEqual([undefined, undefined, undefined]);
        expect(callbackCalled).toBe(3);
    });

    test("can map based on callback return value", () => {
        expect([undefined, null, true, "foo", 42, {}].map((value, index) => "" + index + " -> " + value)).toEqual([
            "0 -> undefined",
            "1 -> null",
            "2 -> true",
            "3 -> foo",
            "4 -> 42",
            "5 -> [object Object]",
        ]);

        var squaredNumbers = [0, 1, 2, 3, 4].map(x => x ** 2);
        expect(squaredNumbers).toEqual([0, 1, 4, 9, 16]);
    });
});

test("rechecks the species result after each callback", () => {
    const source = [1, 2, 3];
    let result;
    source.constructor = {
        [Symbol.species]: function (length) {
            result = new Array(length);
            return result;
        },
    };

    expect(() => {
        source.map((value, index) => {
            if (index === 1) {
                expect(result[0]).toBe(1);
                Object.preventExtensions(result);
            }
            return value;
        });
    }).toThrow(TypeError);
    expect(1 in result).toBeFalse();
    expect(2 in result).toBeFalse();
});
