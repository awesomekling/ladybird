// The first fields store values live at allocation. The object can
// then become old before we store its freshly allocated child.
function child(x) {
    if (x % 499 === 0) gc();
    return { x };
}

function make(left, right) {
    return { left, right, again: left, fresh: child(left.x), last: right };
}

jit.prepare(make);
for (let i = 0; i < 32; ++i) make({ x: i }, { x: -i });
jit.compile(make);

const objects = [];
for (let i = 0; i < 3000; ++i) {
    const object = make({ x: i }, { x: -i });
    if (i % 499 === 0) objects.push(object);
}
gc();
for (const { left, right, again, fresh, last } of objects) {
    console.log(left.x, right.x, left === again, right === last, fresh.x);
}
