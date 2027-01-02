function call(object, keys) {
    return object[keys.method](keys.argument);
}

function callOnTemporary(objects, keys) {
    return objects.first[keys.method](keys.argument);
}

const keys = { method: "abs", argument: -42 };
call(Math, keys);
callOnTemporary({ first: Math }, keys);
