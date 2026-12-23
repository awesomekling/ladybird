test("numbers", () => {
    const literals = [
        ["0", 0],
        ["-0", -0],
        ["-0.0", -0],
        ["7", 7],
        ["-7", -7],
        ["123456789", 123456789],
        ["-123456789", -123456789],
        ["1234567890", 1234567890],
        ["999999999999999", 999999999999999],
        ["1234567890123456", 1234567890123456],
        ["9007199254740993", 9007199254740992],
        ["0.1", 0.1],
        ["-0.5", -0.5],
        ["1.5", 1.5],
        ["123.456", 123.456],
        ["0.000001", 0.000001],
        ["0.30000000000000004", 0.30000000000000004],
        ["12345678.9012345", 12345678.9012345],
        ["0.123456789012345", 0.123456789012345],
        ["0.1234567890123456", 0.1234567890123456],
        ["1.0", 1],
        ["100000000000000.5", 100000000000000.5],
        ["1e3", 1000],
        ["1E-2", 0.01],
        ["1.5e+2", 150],
        ["0e5", 0],
        ["5e-324", 5e-324],
        ["1.7976931348623157e308", 1.7976931348623157e308],
        ["1e400", Infinity],
        ["123456789012345678901234567890", 1.2345678901234568e29],
        ["0.00000000000000000000000000001", 1e-29],
    ];
    for (const [literal, value] of literals) {
        expect(Object.is(JSON.parse(literal), value)).toBeTrue();
        expect(Object.is(JSON.parse("[" + literal + " ,1]")[0], value)).toBeTrue();
        expect(Object.is(JSON.parse('{"k":' + literal + "}").k, value)).toBeTrue();
    }
    for (const literal of ["01", "-", "1.", ".5", "1e", "1e+", "+1", "0x10", "1.e2", "--1", "00", "-01"]) {
        expect(() => JSON.parse(literal)).toThrow(SyntaxError);
        expect(() => JSON.parse("[" + literal + "]")).toThrow(SyntaxError);
    }
});

test("string values of every short length", () => {
    for (let length = 0; length <= 20; ++length) {
        const ascii = "abcdefghijklmnopqrstuvwxyz".slice(0, length);
        const other = "abcdefghijklmnopqrstuvwxyz".slice(1, length + 1);
        const text = JSON.stringify([ascii, other, ascii, { k: ascii, l: other }]);
        const parsed = JSON.parse(text);
        expect(parsed[0]).toBe(ascii);
        expect(parsed[1]).toBe(other);
        expect(parsed[2]).toBe(ascii);
        expect(parsed[3].k).toBe(ascii);
        expect(parsed[3].l).toBe(other);
        expect(JSON.stringify(JSON.parse(text))).toBe(text);
    }
    // Values that have the same length and differ in one place.
    const similar = [];
    for (let i = 0; i < 16; ++i) similar.push("x".repeat(i) + "y" + "x".repeat(15 - i));
    expect(JSON.parse(JSON.stringify(similar.concat(similar)))).toEqual(similar.concat(similar));
    // Values that are not ASCII, in a text that is.
    expect(JSON.parse('["caf\\u00e9","caf\\u00e9","\\u2603"]')).toEqual(["caf\u00e9", "caf\u00e9", "\u2603"]);
    expect(JSON.parse('["caf\u00e9","\u2603","on","on","caf\u00e9"]')).toEqual([
        "caf\u00e9",
        "\u2603",
        "on",
        "on",
        "caf\u00e9",
    ]);
});

test("short non-ASCII strings keep all their code units", () => {
    const values = ["☃", "é", "☺", "☃☃", "☃é", "é☃", "☃☃☃", "☃é☃", "☃☃é", "é☃☃"];
    const repeated = values.concat(values);
    expect(JSON.parse(JSON.stringify(repeated))).toEqual(repeated);
});

test("UTF-16 string values with the same first and last four code units", () => {
    const values = [];
    for (let length = 4; length <= 32; ++length) {
        const word = "質".repeat(length);
        values.push(word, word);
        for (let index = 4; index < length - 4; ++index)
            values.push(word.slice(0, index) + "a" + word.slice(index + 1), word);
    }
    expect(JSON.parse(JSON.stringify(values))).toEqual(values);
});

test("long strings with common prefixes and suffixes", () => {
    for (const unit of ["A", "質"]) {
        for (const length of [17, 33, 255, 256, 257]) {
            const word = unit.repeat(length);
            const other = word.slice(0, 9) + "b" + word.slice(10);
            const values = [word, word, other, other, word];
            expect(JSON.parse(JSON.stringify(values))).toEqual(values);
        }
    }
});

test("escaped values are compared after decoding and checked for malformed escapes", () => {
    const padding = "a".repeat(32);
    const quoted = escape => '"' + padding + escape + padding + '"';
    const text = "[" + [quoted("\\uDC00"), quoted("\\uDC01"), quoted("\\udc00")].join() + "]";
    const first = padding + "\udc00" + padding;
    const second = padding + "\udc01" + padding;
    expect(JSON.parse(text)).toEqual([first, second, first]);
    gc();
    expect(JSON.parse(text)).toEqual([first, second, first]);
    expect(() => JSON.parse(quoted("\\uDC0x"))).toThrow(SyntaxError);
});

test("ASCII bytes can match the sampled UTF-16 code units of a different string", () => {
    // The UTF-16 code unit U+4141 packs the same way as two ASCII A's.
    const ascii = "A".repeat(16);
    const end = "\u4141".repeat(4);
    const other = end + "A".repeat(8) + end;
    for (const string of [ascii, other, ascii, other]) {
        expect(JSON.parse(JSON.stringify(string))).toBe(string);
    }
});

test("repeated object shapes keep each object's property values in order", () => {
    const objects = JSON.parse(
        '[{"a":1,"b":2},{"a":3,"b":4},' +
            '{"a":1,"b":2,"c":3,"d":4,"e":5,"f":6},{"a":7,"b":8,"c":9,"d":10,"e":11,"f":12},' +
            '{"a":1,"b":2,"a":3,"0":4},{"a":5,"b":6,"a":7,"0":8}]'
    );
    expect(objects).toEqual([
        { a: 1, b: 2 },
        { a: 3, b: 4 },
        { a: 1, b: 2, c: 3, d: 4, e: 5, f: 6 },
        { a: 7, b: 8, c: 9, d: 10, e: 11, f: 12 },
        { 0: 4, a: 3, b: 2 },
        { 0: 8, a: 7, b: 6 },
    ]);
    expect(Object.keys(objects[5])).toEqual(["0", "a", "b"]);
});

test("repeated arrays of records produce independent objects", () => {
    for (const word of ["alpha", "私"]) {
        const row = `{"__proto__":null,"x":-0,"word":"${word}","ready":true}`;
        const text = "[" + Array(12).fill(row).join() + "]";
        const first = JSON.parse(text);
        first[3].word = "changed";
        delete first[0].x;
        first.shift();
        for (const array of [JSON.parse(text), JSON.parse(`{"rows":${text}}`).rows]) {
            expect(array).not.toBe(first);
            expect(array).toHaveLength(12);
            expect(array[0]).not.toBe(array[1]);
            expect(array[2]).not.toBe(first[2]);
            expect(array[2].word).toBe(word);
            expect(array[0].x).toBe(-0);
            expect(array[0].__proto__).toBeNull();
            expect(Object.getPrototypeOf(array[0])).toBe(Object.prototype);
            expect(Object.keys(array[0])).toEqual(["__proto__", "x", "word", "ready"]);
        }
        const collected = collectGarbageOnEveryAllocation(() => JSON.parse(text));
        expect(collected[2].word).toBe(word);
        expect(collected[2]).not.toBe(first[2]);
        gc();
        expect(JSON.parse(text)[2].word).toBe(word);
        expect(() => JSON.parse(text + "x")).toThrow(SyntaxError);
        expect(JSON.parse(text.replace(word, "other"))[0].word).toBe("other");
    }
});

test("parsed records keep all their properties as they grow", () => {
    for (const width of [1, 2, 3, 5, 7, 9, 12, 17]) {
        const keys = Array.from({ length: width }, (_, index) => "key" + index);
        const row = "{" + keys.map((key, index) => '"' + key + '":' + index).join() + "}";
        const text = "[" + Array(10).fill(row).join() + "]";
        const first = JSON.parse(text);
        const second = JSON.parse(text);
        second[0].extra = 123;
        second[0][0] = 456;
        expect(second[0].extra).toBe(123);
        expect(second[0][0]).toBe(456);
        expect(second[0][keys[width - 1]]).toBe(width - 1);
        expect(Object.keys(second[1])).toEqual(keys);
        expect(first[0].extra).toBeUndefined();
        expect(first[0][0]).toBeUndefined();
    }
});

test("repeated JSON records preserve indexed and nested properties", () => {
    for (const first of ['{"a":1,"0":"extra"}', '{"a":{"x":1}}', '{"a":[1]}']) {
        const text = "[" + first + ',{"a":2}'.repeat(10) + "]";
        const old = JSON.parse(text);
        const fresh = JSON.parse(text);
        expect(fresh).toEqual(old);
        expect(fresh[0]).not.toBe(old[0]);
        if (typeof old[0].a === "object")
            expect(fresh[0].a).not.toBe(old[0].a);
    }
});

test("JSON record reuse respects changed rows, array boundaries and delimiters", () => {
    const rows = Array.from({ length: 12 }, (_, i) => JSON.stringify({ key: i, value: '}, {"key":' }));
    const text = () => "[ " + rows.join(" ,\n ") + " ]";
    const original = JSON.parse(text());
    const derived = Object.create(original[0]);
    Object.freeze(original[0]);
    Object.setPrototypeOf(original[2], null);
    original[1].key = 42;
    rows[3] = '{"key":-0,"value":"changed"}';
    rows[7] = '{"key":75,"value":"私"}';
    rows.pop();
    const changed = JSON.parse(text());
    expect(changed).toHaveLength(11);
    expect(Object.getPrototypeOf(derived)).not.toBe(changed[0]);
    expect(Object.isFrozen(changed[0])).toBeFalse();
    expect(Object.getPrototypeOf(changed[2])).toBe(Object.prototype);
    expect(changed[1]).not.toBe(original[1]);
    expect(changed[1].key).toBe(1);
    expect(changed[3].key).toBe(-0);
    expect(changed[7].value).toBe("私");
    expect(changed[8].key).toBe(8);
    rows.push('{"key":100,"value":null}');
    const grown = collectGarbageOnEveryAllocation(() => JSON.parse(text()));
    expect(grown[7].value).toBe("私");
    expect(grown[11].key).toBe(100);
    JSON.parse(text());
    const removed = rows.shift();
    const shifted = JSON.parse(text());
    expect(shifted[0].key).toBe(1);
    expect(shifted[2].key).toBe(-0);
    expect(shifted[6].value).toBe("私");
    expect(shifted[10].key).toBe(100);
    rows.unshift(removed);
    JSON.parse(text());
    expect(() => JSON.parse(text().replace(" ,", " !"))).toThrow(SyntaxError);
    rows[1] = "[1]";
    expect(JSON.parse(text())[1]).toEqual([1]);
    rows[4] = '{"key":}';
    expect(() => JSON.parse(text())).toThrow(SyntaxError);
});

test("parsing a serialized edit gives fresh objects and the values in the text", () => {
    const rows = JSON.parse("[" + Array(12).fill('{"id":0,"word":"old","__proto__":null}').join() + "]");
    for (const word of ["ascii", "é", "私", "\ud800"]) {
        rows[3].word = word;
        const text = JSON.stringify({ rows });
        rows[3].word = "later";
        const copy = JSON.parse(text).rows;
        expect(copy[3].word).toBe(word);
        expect(copy[3]).not.toBe(rows[3]);
        expect(copy[0]).not.toBe(copy[1]);
        expect(copy[0].__proto__).toBeNull();
        expect(Object.getPrototypeOf(copy[0])).toBe(Object.prototype);
        expect(() => JSON.parse(text + "]")).toThrow(SyntaxError);
    }
    for (const id of [-0, NaN, Infinity, -Infinity, 4.25]) {
        rows[0].id = id;
        const text = JSON.stringify(rows);
        expect(JSON.parse(text)[0].id).toBe(Number.isFinite(id) ? id + 0 : null);
    }
    rows.pop();
    const text = JSON.stringify(rows);
    const copy = collectGarbageOnEveryAllocation(() => JSON.parse(text));
    expect(copy).toHaveLength(11);
    expect(copy[0].id).toBe(4.25);
    expect(copy[0]).not.toBe(rows[0]);
});
