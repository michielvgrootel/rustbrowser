// Structured-clone messages cross realm threads as data, never as Boa values. Objects are stored
// in a node table so cycles and repeated references survive; unsupported host objects are rejected.
(function () {
  var failure = function (message) {
    var error = typeof DOMException === 'function'
      ? new DOMException(message, 'DataCloneError') : new Error(message);
    if (typeof DOMException !== 'function' || !(error instanceof DOMException)) {
      error.name = 'DataCloneError';
    }
    return error;
  };
  var special_number = function (value) {
    if (typeof value === 'number' && !isFinite(value)) {
      return value !== value ? 'NaN' : value < 0 ? '-Infinity' : 'Infinity';
    }
    return null;
  };
  var bytes_of = function (buffer) {
    var bytes = new Uint8Array(buffer), out = new Array(bytes.length);
    for (var i = 0; i < bytes.length; i++) out[i] = bytes[i];
    return out;
  };
  var buffer_of = function (bytes) {
    var buffer = new ArrayBuffer(bytes.length), view = new Uint8Array(buffer);
    for (var i = 0; i < bytes.length; i++) view[i] = bytes[i];
    return buffer;
  };
  var view_names = ['Int8Array', 'Uint8Array', 'Uint8ClampedArray', 'Int16Array',
    'Uint16Array', 'Int32Array', 'Uint32Array', 'Float32Array', 'Float64Array',
    'BigInt64Array', 'BigUint64Array'];

  globalThis.__fritsMessageEncode = function (value) {
    var values = [], nodes = [];
    var encode = function (input) {
      if (input === null) return ['n'];
      var type = typeof input;
      if (type === 'undefined') return ['u'];
      if (type === 'boolean') return ['b', input];
      if (type === 'string') return ['s', input];
      if (type === 'bigint') return ['g', input.toString()];
      if (type === 'number') {
        var special = special_number(input);
        if (special) return ['N', special];
        if (input === 0 && 1 / input < 0) return ['Z'];
        return ['d', input];
      }
      if (type !== 'object') throw failure('A function or symbol cannot be cloned.');
      for (var i = 0; i < values.length; i++) {
        if (values[i] === input) return ['r', i];
      }
      var index = values.length;
      values.push(input); nodes.push(null);
      if (input instanceof Date) {
        var time = input.getTime();
        nodes[index] = { kind: 'date', time: isNaN(time) ? 'NaN' : String(time) };
      } else if (Array.isArray(input)) {
        var items = new Array(input.length);
        for (var a = 0; a < input.length; a++) items[a] = encode(input[a]);
        nodes[index] = { kind: 'array', items: items };
      } else if (input instanceof ArrayBuffer) {
        nodes[index] = { kind: 'buffer', bytes: bytes_of(input) };
      } else if (ArrayBuffer.isView(input)) {
        var name = input.constructor.name;
        if (name !== 'DataView' && view_names.indexOf(name) < 0) {
          throw failure('This typed array cannot be cloned.');
        }
        nodes[index] = { kind: 'view', name: name, bytes: bytes_of(input.buffer),
          offset: input.byteOffset, length: name === 'DataView' ? input.byteLength : input.length };
      } else {
        var prototype = Object.getPrototypeOf(input);
        if (prototype !== Object.prototype && prototype !== null) {
          throw failure('This host object cannot be cloned.');
        }
        var properties = [], keys = Object.keys(input);
        for (var k = 0; k < keys.length; k++) properties.push([keys[k], encode(input[keys[k]])]);
        nodes[index] = { kind: 'object', properties: properties };
      }
      return ['r', index];
    };
    return JSON.stringify({ nodes: nodes, root: encode(value) });
  };

  globalThis.__fritsMessageDecode = function (raw) {
    var packet = JSON.parse(raw), nodes = packet.nodes, built = [];
    var build = function (index) {
      if (built[index] !== undefined) return built[index];
      var node = nodes[index];
      if (!node) throw failure('The cloned message is malformed.');
      var out;
      if (node.kind === 'array') {
        out = new Array(node.items.length); built[index] = out;
        for (var i = 0; i < node.items.length; i++) out[i] = read(node.items[i]);
      } else if (node.kind === 'object') {
        out = {}; built[index] = out;
        for (var p = 0; p < node.properties.length; p++) {
          var property = node.properties[p];
          Object.defineProperty(out, property[0], { value: read(property[1]),
            enumerable: true, configurable: true, writable: true });
        }
      } else if (node.kind === 'buffer') {
        out = buffer_of(node.bytes);
      } else if (node.kind === 'date') {
        out = new Date(Number(node.time));
      } else if (node.kind === 'view') {
        var buffer = buffer_of(node.bytes);
        if (node.name === 'DataView') out = new DataView(buffer, node.offset, node.length);
        else {
          if (view_names.indexOf(node.name) < 0 || typeof globalThis[node.name] !== 'function') {
            throw failure('This typed array cannot be cloned.');
          }
          out = new globalThis[node.name](buffer, node.offset, node.length);
        }
      } else throw failure('The cloned message is malformed.');
      built[index] = out;
      return out;
    };
    var read = function (tag) {
      switch (tag[0]) {
        case 'n': return null;
        case 'u': return undefined;
        case 'b': return tag[1];
        case 's': return tag[1];
        case 'g': return BigInt(tag[1]);
        case 'd': return tag[1];
        case 'Z': return -0;
        case 'N': return tag[1] === 'NaN' ? NaN : tag[1] === 'Infinity' ? Infinity : -Infinity;
        case 'r': return build(tag[1]);
        default: throw failure('The cloned message is malformed.');
      }
    };
    return read(packet.root);
  };
})();
