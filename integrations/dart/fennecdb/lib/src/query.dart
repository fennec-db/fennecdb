// The query builder: FennecQL text and its parameters from a chain of calls.
//
//     final rows = await db.from('docs')
//         .select(['title'])
//         .where('year', '>=', 2024)
//         .near('embed', vector, ef: 64)
//         .limit(5)
//         .rows();
//
// It makes the text web/fennec.js's builder makes of the same chain, to the
// byte, as the Python, Go, .NET, Swift and Kotlin builders do:
// integrations/builder-golden.json holds the chains and what each must make,
// and every builder's tests run it. Every value goes in as a parameter; a
// name -- a collection, a field, a path into a json field -- cannot, so
// names are checked against FennecQL's own rule, and that check is the
// injection boundary. A step the builder refuses throws as it is called
// (FennecCode.builder), its message the JS builder's.

import 'dart:convert' show jsonEncode, utf8;
import 'dart:typed_data';

import 'fennec.dart';
import 'values.dart';

FennecException _refuse(String message) => FennecException(FennecCode.builder, message);

/// A condition: what [Cond.or], [Cond.and], [Cond.not], [Cond.raw] and
/// [Cond.cmp] make. A `Map` is one too, the JS builder's object condition:
/// each field's value is equality, `null` is `is null`, and a map is its
/// operators -- `{'year': {'gte': 2024}}` -- in the map's order, which is the
/// text's.
class Cond {
  final Node _node;
  Cond._(this._node);

  /// Joins conditions with `or`, one at least; a map is an object condition.
  /// Of none, `or` is false: left out as an empty condition is, the list of
  /// teams of a user who has none answered every row.
  static Cond or(List<Object> conds) => conds.isEmpty
      ? throw _refuse('`or` takes at least one condition')
      : Cond._(Node('or', items: conds.map(_toNode).toList()));

  /// Joins conditions with `and`: `where` already ands, so this is only needed inside [or].
  static Cond and(List<Object> conds) => Cond._(Node('and', items: conds.map(_toNode).toList()));

  /// Negates a condition.
  static Cond not(Object cond) => Cond._(Node('not', items: [_toNode(cond)]));

  /// What the builder cannot express (a function call): each `?` is bound to
  /// the next parameter -- a literal `?` goes in as one too.
  /// `Cond.raw('cosine(embed, ?) > ?', [vector, 0.5])` It is one condition,
  /// in parentheses beside another, and never a clause.
  static Cond raw(String sql, [List<Object?> params = const []]) =>
      Cond._(Node('raw', sql: sql, values: params.map((p) => p is Param ? p : normalize(p, 'raw')).toList()));

  /// One comparison, `where`'s three arguments as a condition.
  static Cond cmp(String field, String op, Object? value) => Cond._(_condOf(field, op, value));
}

/// A value a write works out over the row it writes, rendered as FennecQL
/// with its values as parameters: [Computed.inc] and [Computed.expr], as the
/// JS builder's `inc` and `expr`. An expression is a column too -- of
/// [Query.select], or a key of [Query.group] -- as are [Computed.bucket],
/// [Computed.countDistinct], [Computed.first] and [Computed.last], and [as]
/// names the column it answers under.
class Computed {
  final Object? _by;
  final String? _sql;
  final List<Object?> _params;
  final String? _name;
  Computed._(this._by, this._sql, this._params, [this._name]);

  /// `{'n': Computed.inc(1)}` in an update: the field plus [by], counting
  /// from 0 where it is null -- `n: coalesce(n, 0) + $1` -- worked out under
  /// the write lock, so increments from many clients all land.
  static Computed inc([Object? by = 1]) {
    if (!(by is num && by.isFinite)) throw _refuse('inc() takes a number: ${by is num ? by : jsonEncode(by)}');
    return Computed._(by, null, const []);
  }

  /// A value as a FennecQL expression over the row, each `?` bound to the
  /// next parameter: `Computed.expr('now()')`, `Computed.expr('price * ?', [1.2])`.
  /// In a select list it is a column: `Computed.expr('sum(px * qty) / sum(qty)').as('vwap')`.
  ///
  /// The text is trusted FennecQL, written into the statement as it is: the
  /// code's own, never a value from a user, which goes in as a `?`'s
  /// parameter. Names and this text are where an injection would get through.
  static Computed expr(String sql, [List<Object?> params = const []]) => Computed._(null, sql, params);

  /// `bucket(field, interval)`: the start of the interval a timestamp falls
  /// in -- `'15m'`, `'1h'`, `'1d'`, `'1w'` (from a Monday), `'1mo'`, `'1y'`,
  /// in UTC -- for a select list or a group. The interval is written into
  /// the text, since it is a part of the statement's shape. Given a [zone]
  /// -- an IANA name, `'Europe/Istanbul'`, or an offset, `'+03:00'` -- by
  /// its clock: a day from local midnight, 23 or 25 hours where it changes
  /// to or from daylight time. The zone goes as a parameter.
  static Computed bucket(String field, String interval, [String? zone]) {
    if (!_interval.hasMatch(interval)) {
      throw _refuse("bucket() takes an interval such as '15m', '1h', '1d', '1w' or '1mo': ${_quote(interval)}");
    }
    if (zone == null) return Computed._(null, 'bucket(${_pathOf(field)}, $interval)', const []);
    if (zone.isEmpty) {
      throw _refuse(
          "bucket() takes a zone's name, such as 'Europe/Istanbul', or an offset, such as '+03:00': ${_quote(zone)}");
    }
    return Computed._(null, 'bucket(${_pathOf(field)}, $interval, ?)', [zone]);
  }

  /// `count(distinct field)`: how many distinct values the rows hold.
  static Computed countDistinct(String field) => Computed._(null, 'count(distinct ${_pathOf(field)})', const []);

  /// `distance(field, point)`: the metres from a point, `[lon, lat]`, to the
  /// row's -- `Computed.distance('loc', [13.4, 52.5]).as('m')`, what Redis's
  /// `GEOSEARCH ... WITHDIST` answers with.
  static Computed distance(String field, Object? point) => Computed._(null, 'distance(${_pathOf(field)}, ?)', [point]);

  /// `first(field)`, or `first(field by key)`: the value of the row least by
  /// [by] -- by the order the rows were written without one -- that has a
  /// value; a bar's open is `Computed.first('px', 'at')`.
  static Computed first(String field, [String? by]) => _pick('first', field, by);

  /// `last(field [by key])`: as [first], the row greatest by [by].
  static Computed last(String field, [String? by]) => _pick('last', field, by);

  static Computed _pick(String fn, String field, String? by) =>
      Computed._(null, '$fn(${_pathOf(field)}${by == null ? '' : ' by ${_pathOf(by)}'})', const []);

  /// The name the column answers under: `select ... as <name>`.
  Computed as(String name) => Computed._(_by, _sql, _params, _identOf(name, 'column'));
}

// `15m`, `1h`, `1d`, `1w`, `3mo`, `1y`: what `bucket` takes.
final _interval = RegExp(r'^[1-9][0-9]*(ms|s|m|h|d|w|mo|y)$');

/// One value used in more than one place of a statement, bound once: each
/// use writes the same `$n`, where the same value given twice is two
/// parameters -- the amount taken and the amount checked one value, never
/// two a caller could let drift apart. It goes wherever a value goes -- a
/// filter, an `in` list's element, a document, [Computed.expr]'s and
/// [Cond.raw]'s `?`, [Computed.distance]'s point, [Query.near]'s vector,
/// [Query.match]'s words -- and is told by its identity: two [Param]s of one
/// value are two parameters.
///
///     final amount = Param(300);
///     db.from('accounts').where({'name': 'ada', 'balance': {'gte': amount}})
///         .toUpdate({'balance': Computed.expr('balance - ?', [amount])}, require: 1)
///     // set accounts {balance: balance - $1} where name = $2 and balance >= $1 require 1, [300, ada]
///
/// It is a value, never a map of operators, and goes where a value stands,
/// not inside a list or a map.
class Param {
  final Object? value;
  Param(this.value) {
    if (value is Param) throw _refuse('param() takes a value, not another param()');
  }
}

// A value as the builder checks it: a param's own.
Object? _valueOf(Object? v) => v is Param ? v.value : v;

/// One key of a lookup's order: a field, `asc` or `desc`, and a collation
/// (`tr` or `und`).
class SortKey {
  final String field;
  final String direction;
  final String? collate;
  const SortKey(this.field, [this.direction = 'asc', this.collate]);
}

class Node {
  final String t; // and, or, not, null, in, sub, cmp, within, dist, raw
  final List<Node> items;
  final String field;
  final String op;
  final Object? value;
  final List<Object?> values;
  final bool negated;
  final String sql;

  Node(this.t,
      {this.items = const [],
      this.field = '',
      this.op = '',
      this.value,
      this.values = const [],
      this.negated = false,
      this.sql = ''});
}

const _maxLookupDepth = 8;

const _ops = {
  '=': '=', 'eq': '=', //
  '!=': '!=', 'ne': '!=', 'neq': '!=',
  '<': '<', 'lt': '<',
  '<=': '<=', 'lte': '<=', 'le': '<=',
  '>': '>', 'gt': '>',
  '>=': '>=', 'gte': '>=', 'ge': '>=',
  // `like` is SQL's pattern, `%` and `_`, as FennecQL reads the word;
  // `contains` finds the text anywhere, whatever the case.
  '~': '~', 'contains': '~', 'like': 'like',
  'has': 'has',
  'in': 'in',
};

// FennecQL's identifier: the lexer's rule, as the JS builder writes it.
final _ident = RegExp(r'^[\p{Alphabetic}_][\p{Alphabetic}\p{N}_]*$', unicode: true);
final _path =
    RegExp(r'^[\p{Alphabetic}_][\p{Alphabetic}\p{N}_]*(\.[\p{Alphabetic}_][\p{Alphabetic}\p{N}_]*)*$', unicode: true);

String _quote(String s) {
  final out = StringBuffer();
  quote(s, out);
  return out.toString();
}

String _identOf(String name, [String what = 'field']) =>
    _ident.hasMatch(name) ? name : throw _refuse('invalid $what name: ${_quote(name)}');

/// A lookup's side: a field's name, or a list of them for a key over
/// several fields; anything else is no name.
List<String>? _namesOf(Object? v) => switch (v) {
      null => null,
      final String s => [s],
      final List l when l.every((x) => x is String) => l.cast<String>(),
      _ => throw _refuse('invalid field name: ${_quote('$v')}'),
    };

/// A field's name, or a path into a json field: `meta.lang`.
String _pathOf(String name) => _path.hasMatch(name) ? name : throw _refuse('invalid field name: ${_quote(name)}');

// The JS builder's aggregate pattern, case-blind over ASCII as JavaScript's
// `i` flag without `u` is.
const _names = r'[A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)*';
final _aggregate = RegExp(
    r'^(count)\(\*?\)$|^count\(\s*distinct\s+(' +
        _names +
        r')\s*\)$|^(sum|avg|min|max|first|last)\((' +
        _names +
        r')\)$',
    caseSensitive: false);

// What makes an expression an aggregate's: a call of one, any the engine has.
final _aggregateCall = RegExp(
    r'\b(count|sum|avg|min|max|first|last|approx_count_distinct|hll_accumulate|hll_combine)\s*\(',
    caseSensitive: false);

/// What JavaScript's `String.prototype.trim` takes off. Dart's own `trim`
/// takes Unicode's White_Space, which holds U+0085 where JavaScript's does
/// not.
bool _jsSpace(int c) =>
    const [0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x20, 0xa0, 0x1680, 0x2028, 0x2029, 0x202f, 0x205f, 0x3000, 0xfeff]
        .contains(c) ||
    (c >= 0x2000 && c <= 0x200a);

String _jsTrim(String s) {
  var a = 0, b = s.length;
  while (a < b && _jsSpace(s.codeUnitAt(a))) {
    a++;
  }
  while (b > a && _jsSpace(s.codeUnitAt(b - 1))) {
    b--;
  }
  return s.substring(a, b);
}

/// A select item's name: a field, or an aggregate of one spelled as
/// FennecQL spells it -- `count(*)`, `count(distinct user)`, `sum(total)`,
/// `avg(f)`, `min(f)`, `max(f)`, `first(f)`, `last(f)`, a path where a field
/// goes -- answering under that name.
(String, bool) _columnName(String name) {
  final m = _aggregate.firstMatch(_jsTrim(name));
  if (m == null) return (_pathOf(name), false);
  if (m[1] != null) return ('count(*)', true);
  if (m[2] != null) return ('count(distinct ${m[2]})', true);
  return ('${m[3]!.toLowerCase()}(${m[4]})', true);
}

/// A select item: a name, or an expression -- an aggregate's when it calls one.
(Object, bool) _column(Object c) => switch (c) {
      String() => _columnName(c),
      Computed(_sql: final String sql) => (c, _aggregateCall.hasMatch(sql)),
      _ => throw _refuse('a column is a name or an expression, and inc() is neither'),
    };

/// A group key: a field or a path, a name the list gives a column, or an expression.
Object _groupKey(Object k) => switch (k) {
      String() => _pathOf(k),
      Computed(_sql: String()) => k,
      _ => throw _refuse('a group key is a name or an expression, and inc() is neither'),
    };

/// A value made the next parameter, `what` -- its field -- naming one that is
/// refused.
typedef _Bind = String Function(Object? v, [String what]);

/// An expression's text, each `?` bound to the next of its parameters.
String _exprText(Computed v, _Bind bind, String what) {
  final pieces = v._sql!.split('?');
  final out = StringBuffer();
  for (var i = 0; i < pieces.length - 1; i++) {
    if (i >= v._params.length) throw _refuse('expr(): more `?` placeholders than parameters');
    out
      ..write(pieces[i])
      ..write(bind(v._params[i], what));
  }
  if (pieces.length - 1 != v._params.length) throw _refuse('expr(): too many parameters given');
  return _ended((out..write(pieces.last)).toString());
}

/// The fields a user may see, none of them, were every one.
const _noField = "select names the fields it answers, one at least: '*' is every one";

/// A raw's or an expr's text, a comment at its end closed with its line: over
/// what the builder writes after it, it took an update's `require`, and the
/// parenthesis a raw stands in.
String _ended(String text) => text.contains('--') || text.contains('#') ? '$text\n' : text;

/// What a refusal says of a value that is a part of the statement's text, or
/// is bound where a whole value stands and never from inside a list or a json
/// value: every builder's words (builder-golden.json). Null for any other.
String? notText(Object? v) => switch (v) {
      Param() => ' (a param() inside a value)',
      Query() => " (a query is one only as an `in`'s list)",
      Computed(_sql: null) => ' (an inc() where a plain value goes)',
      Computed() => ' (an expr() where a plain value goes)',
      Cond() => ' (a condition where a plain value goes)',
      _ => null,
    };

/// A select item or a group key as text, an expression's values bound.
String _columnText(Object c, _Bind bind) {
  if (c is! Computed) return c as String;
  final text = _exprText(c, bind, 'select');
  return c._name == null ? text : '$text as ${c._name}';
}

bool _direction(String dir) => switch (dir.toLowerCase()) {
      'asc' => true,
      'desc' => false,
      _ => throw _refuse("order direction must be 'asc' or 'desc': $dir"),
    };

String? _collation(String? name) => switch (name) {
      null || 'und' || 'tr' => name,
      _ => throw _refuse("unknown collation: ${_quote(name)}; there are 'und' and 'tr'"),
    };

/// A facet clause: its field, `top`, range bounds as written and whether it
/// is disjunctive.
typedef _Facet = (String field, int? top, List<String>? ranges, bool disjunctive);

/// A number as JavaScript's `String` writes it, the text every other
/// builder makes: Dart writes a double as JavaScript does but for the `.0`
/// of a whole one (2500.0).
String _jsNumber(num n) {
  if (n is double && n == n.truncateToDouble() && n.abs() < 1e21) return BigInt.from(n).toString();
  return n.toString();
}

/// A count, a whole number JavaScript holds exactly. `limit`, `offset` and a
/// facet's `top` go as parameters, so a page of any size or place is one
/// text; `ef`, `candidates`, `k` and a snippet's words are written in, as
/// FennecQL takes them.
int _whole(int n, String what) =>
    n >= 0 && n <= 9007199254740991 ? n : throw _refuse('$what must be a non-negative integer: $n');

Node _toNode(Object c) => switch (c) {
      Cond() => c._node,
      Map() => _objectCond(c),
      _ => throw _refuse('expected an object as a condition: ${writeJson(normalize(c))}'),
    };

Node _objectCond(Map<Object?, Object?> obj) {
  final items = [for (final e in obj.entries) _fieldCond(_pathOf(e.key.toString()), e.value)];
  return items.length == 1 ? items[0] : Node('and', items: items);
}

Node _condOf(String field, String op, Object? value) {
  final o = _ops[op] ?? (throw _refuse('unknown operator `$op`'));
  final f = _pathOf(field);
  return o == 'in' ? _inCond(f, value) : _cmp(f, o, value);
}

/// One field's condition: a value is equality, null is null, a map its operators.
Node _fieldCond(String field, Object? spec) {
  if (spec == null) return Node('null', field: field);
  if (spec is! Map) return _cmp(field, '=', spec);
  final items = <Node>[];
  for (final e in spec.entries) {
    final k = e.key.toString();
    if (k == 'not') {
      items.add(e.value == null
          ? Node('null', field: field, negated: true)
          : Node('not', items: [_fieldCond(field, e.value)]));
      continue;
    }
    // A point's: in the box `[west, south, east, north]`, and the metres
    // from a point, compared.
    if (k == 'within') {
      items.add(Node('within', field: field, value: e.value));
      continue;
    }
    if (k == 'distance') {
      items.add(_distanceCond(field, e.value));
      continue;
    }
    final op = _ops[k] ?? (throw _refuse('unknown operator `$k` (field: $field)'));
    items.add(op == 'in' ? _inCond(field, e.value) : _cmp(field, op, e.value));
  }
  return switch (items.length) {
    0 => throw _refuse('empty condition object (field: $field)'),
    1 => items[0],
    _ => Node('and', items: items),
  };
}

/// `{'from': [lon, lat], 'lte': 500}`: a point's distance, compared --
/// `distance(loc, $1) <= $2`, each comparison given its own.
Node _distanceCond(String field, Object? spec) {
  // A param's point and metres are held to what it holds, and bound as the param.
  final from = spec is Map ? _valueOf(spec['from']) : null;
  if (spec is! Map || from is! List || from is TypedData) {
    throw _refuse('distance takes { from: [lon, lat], <op>: metres } (field: $field)');
  }
  final items = <Node>[];
  for (final e in spec.entries) {
    final k = e.key.toString();
    if (k == 'from') continue;
    final op = _ops[k];
    if (op == null || op == 'in' || op == 'has' || op == '~' || op == 'like' || _valueOf(e.value) is! num) {
      throw _refuse('distance compares metres with lt, lte, gt, gte, eq or ne: $k (field: $field)');
    }
    items.add(Node('dist', field: field, op: op, value: e.value, values: [spec['from']]));
  }
  return switch (items.length) {
    0 => throw _refuse('distance needs a comparison, as lte: metres (field: $field)'),
    1 => items[0],
    _ => Node('and', items: items),
  };
}

Node _inCond(String field, Object? values) {
  // `{customer: {in: from('customers').select(['id'])}}`: the inner query
  // runs once, before the outer one, and its one column is the list --
  // `customer in (get customers select id ...)`.
  if (values is Query) return Node('sub', field: field, value: values);
  // A typed list is no array to JavaScript's Array.isArray either.
  if (values is! List || values is TypedData) throw _refuse('`in` expects an array (field: $field)');
  if (values.isEmpty) throw _refuse('`in` does not accept an empty array (field: $field)');
  return Node('in', field: field, values: values);
}

/// `= null` and `is null` find the same rows in FennecQL; SQL's `= null` finds
/// none, so the text says the one both read alike.
Node _cmp(String field, String op, Object? value) {
  if (value != null) return Node('cmp', field: field, op: op, value: value);
  return switch (op) {
    '=' => Node('null', field: field),
    '!=' => Node('null', field: field, negated: true),
    _ => throw _refuse('`$op` cannot be used with null (field: $field)'),
  };
}

/// Flattens empty and single-child junctions before rendering: the
/// parentheses depend on the child count, and rendering binds parameters.
Node? _prune(Node c) {
  if (c.t == 'and' || c.t == 'or') {
    final items = c.items.map(_prune).whereType<Node>().toList();
    if (items.isEmpty) return null;
    return items.length == 1 ? items[0] : Node(c.t, items: items);
  }
  if (c.t == 'not') {
    final item = _prune(c.items[0]);
    return item == null ? null : Node('not', items: [item]);
  }
  return c;
}

String _render(Node c, _Bind bind, [String? parent]) {
  switch (c.t) {
    case 'and' || 'or':
      final s = c.items.map((x) => _render(x, bind, c.t)).join(' ${c.t} ');
      // `and` binds tighter than `or`: one inside the other needs parens.
      return parent != null && parent != c.t ? '($s)' : s;
    case 'not':
      return 'not (${_render(c.items[0], bind)})';
    case 'null':
      return '${c.field} is ${c.negated ? 'not ' : ''}null';
    case 'in':
      return '${c.field} in [${c.values.map((v) => bind(v, c.field)).join(', ')}]';
    case 'sub':
      // Its parameters numbered where its text stands, after the outer
      // query's before it.
      return '${c.field} in (${(c.value as Query)._inner(bind)})';
    case 'cmp':
      return '${c.field} ${c.op} ${bind(c.value, c.field)}';
    case 'within':
      return 'within(${c.field}, ${bind(c.value, c.field)})';
    case 'dist':
      final point = bind(c.values[0], c.field);
      return 'distance(${c.field}, $point) ${c.op} ${bind(c.value, c.field)}';
  }
  final pieces = c.sql.split('?');
  final out = StringBuffer();
  for (var i = 0; i < pieces.length - 1; i++) {
    if (i >= c.values.length) throw _refuse('raw(): more `?` placeholders than parameters');
    out
      ..write(pieces[i])
      ..write(bind(c.values[i], 'raw'));
  }
  if (pieces.length - 1 != c.values.length) throw _refuse('raw(): too many parameters given');
  final text = _ended((out..write(pieces.last)).toString());
  // Beside another condition it is one of its own: an `or` in it, bare, took
  // the rows the other had left out -- `del docs where owner = $1 and x = $2
  // or x = $3` took anybody's whose x is $3 -- and a clause in it is refused
  // where the parenthesis closes.
  return parent == null ? text : '($text)';
}

// Whether a condition reads only the collections it names: a `raw` fragment
// may read one of its own, and an inner query's go to [add].
bool _readsKnown(Node c, void Function(String) add) {
  switch (c.t) {
    case 'and' || 'or' || 'not':
      return c.items.every((x) => _readsKnown(x, add));
    case 'sub':
      final inner = (c.value as Query).reads;
      inner?.forEach(add);
      return inner != null;
    case 'raw':
      return !RegExp(r'\bget\b', caseSensitive: false).hasMatch(c.sql);
  }
  return true;
}

/// A statement and its parameters, as they would be run.
typedef Statement = ({String text, List<Object?> params});

typedef Exec = Future<Answer> Function(String text, List<Object?> params);

class _Vector {
  final String field;
  final Object? vector;
  final int? n;
  final bool exact;
  _Vector(this.field, this.vector, this.n, this.exact);
}

// One key of an order: a name, or an expression over the row whose values
// are bound where the order clause stands.
class _Key {
  final String field;
  final Computed? expr;
  final bool asc;
  final String? collate;
  _Key(this.field, this.asc, this.collate, [this.expr]);
}

class _Level {
  final String collection;
  final List<String> on, parent;
  final List<Object>? project, group;
  final List<Node> cond;
  final bool required;
  final List<_Key> order;
  final int? limit;
  final int offset;
  _Level(this.collection, this.on, this.parent, this.project, this.group, this.cond, this.required, this.order,
      this.limit, this.offset);
}

/// A `highlight` (no [words]) or a `snippet` in the select list.
class _Mark {
  final String field;
  final int? words;
  final String? ellipsis, pre, post;
  _Mark(this.field, this.words, this.ellipsis, this.pre, this.post);
  String get kind => words == null ? 'highlight' : 'snippet';
}

/// A mark's tags: both or neither, each text. Taken as any value so that a
/// value read out of JSON is refused with the JS builder's message, not a
/// cast error.
(String?, String?) _tags(Object? pre, Object? post, String what) {
  if (pre == null && post == null) return (null, null);
  if (pre == null || post == null) throw _refuse('$what takes both pre and post, or neither');
  return (_textOf(pre, '$what pre'), _textOf(post, '$what post'));
}

String _textOf(Object? v, String what) =>
    v is String ? v : throw _refuse('$what must be text: ${writeJson(normalize(v))}');

/// A query over one collection, made by [Fennec.from] or [Query.from].
/// Immutable: each call hands back a new one, so a base query can be kept
/// and branched from.
class Query {
  final String collection;
  final Exec? _exec;
  // What runs the reads where they go elsewhere than the writes; null, _exec.
  final Exec? _read;
  final List<Object>? _project; // each a name or a Computed
  final bool _aggregate;
  final List<Object>? _group; // each a name or a Computed
  final List<Node> _cond;
  final _Vector? _near;

  /// The field, the words (text, or a [Param] holding it), the text written
  /// after them -- ` fuzzy` alone for the default, ` fuzzy 1`, or none --
  /// and whether the last word is a prefix.
  final (String, Object, String, bool)? _match;

  /// Whether [match] was called while no [near] was there: a [fuse] reads
  /// both ways, and the text keeps the chain's order.
  final bool _matchFirst;
  final _Vector? _rerank;
  final (int?, int?)? _fuse;
  final List<_Key> _order;
  final int? _limit;
  final int _offset;
  // ` require n`, or none.
  final String _require;
  final bool _count;
  final List<_Level> _lookups;
  final List<_Mark> _marks;
  final List<_Facet> _facets;

  Query._(this.collection,
      {Exec? exec,
      Exec? read,
      List<Object>? project,
      bool aggregate = false,
      List<Object>? group,
      List<Node> cond = const [],
      _Vector? near,
      (String, Object, String, bool)? match,
      bool matchFirst = false,
      _Vector? rerank,
      (int?, int?)? fuse,
      List<_Key> order = const [],
      int? limit,
      int offset = 0,
      String require = '',
      bool count = false,
      List<_Level> lookups = const [],
      List<_Mark> marks = const [],
      List<_Facet> facets = const []})
      : _exec = exec,
        _read = read,
        _project = project,
        _aggregate = aggregate,
        _group = group,
        _cond = cond,
        _near = near,
        _match = match,
        _matchFirst = matchFirst,
        _rerank = rerank,
        _fuse = fuse,
        _order = order,
        _limit = limit,
        _offset = offset,
        _require = require,
        _count = count,
        _lookups = lookups,
        _marks = marks,
        _facets = facets;

  /// A query bound to no database: for its text alone, [toFennecQL].
  static Query from(String collection) => Query._(_identOf(collection, 'collection'));

  // A copy with what changes; `_keep` tells a field left as it is from one
  // set to null.
  static const _keep = Object();

  Query _with({
    Object? exec = _keep,
    Object? read = _keep,
    Object? project = _keep,
    bool? aggregate,
    Object? group = _keep,
    List<Node>? cond,
    Object? near = _keep,
    Object? match = _keep,
    bool? matchFirst,
    Object? rerank = _keep,
    Object? fuse = _keep,
    List<_Key>? order,
    Object? limit = _keep,
    int? offset,
    String? require,
    bool? count,
    List<_Level>? lookups,
    List<_Mark>? marks,
    List<_Facet>? facets,
  }) =>
      Query._(collection,
          exec: identical(exec, _keep) ? _exec : exec as Exec?,
          read: identical(read, _keep) ? _read : read as Exec?,
          project: identical(project, _keep) ? _project : project as List<Object>?,
          aggregate: aggregate ?? _aggregate,
          group: identical(group, _keep) ? _group : group as List<Object>?,
          cond: cond ?? _cond,
          near: identical(near, _keep) ? _near : near as _Vector?,
          match: identical(match, _keep) ? _match : match as (String, Object, String, bool)?,
          matchFirst: matchFirst ?? _matchFirst,
          rerank: identical(rerank, _keep) ? _rerank : rerank as _Vector?,
          fuse: identical(fuse, _keep) ? _fuse : fuse as (int?, int?)?,
          order: order ?? _order,
          limit: identical(limit, _keep) ? _limit : limit as int?,
          offset: offset ?? _offset,
          require: require ?? _require,
          count: count ?? _count,
          lookups: lookups ?? _lookups,
          marks: marks ?? _marks,
          facets: facets ?? _facets);

  /// The query bound to whatever runs a text and its parameters -- and,
  /// given [read], its reads ([rows], [answer], [count], [first], [explain])
  /// to that: a connection reading near hands its reads to a read replica
  /// near it, its writes home (`Reads.nearest`).
  Query bind(Exec exec, {Exec? read}) => _with(exec: exec, read: read);

  /// Every collection the query reads -- its own, each lookup's and each
  /// inner query's of an `in` -- or null when a `raw` fragment may read one
  /// more: a live query runs again when one of them is written.
  List<String>? get reads {
    final out = <String>{collection};
    if (!_cond.every((c) => _readsKnown(c, out.add))) return null;
    for (final l in _lookups) {
      out.add(l.collection);
      if (!l.cond.every((c) => _readsKnown(c, out.add))) return null;
    }
    return out.toList();
  }

  /// `select a, b`; `'*'` is every field, and a list that holds none is
  /// refused. Aggregates go in the same
  /// list as FennecQL spells them and answer under that name:
  /// `select(['status', 'count(*)', 'sum(total)']).group('status')`. An
  /// expression -- [Computed.expr], [Computed.bucket],
  /// [Computed.countDistinct], [Computed.first], [Computed.last] -- answers
  /// under the name its [Computed.as] gives it:
  /// `select(['sym', Computed.expr('sum(px * qty) / sum(qty)').as('vwap')]).group('sym')`.
  Query select(List<Object> columns) {
    if (columns.isEmpty) throw _refuse(_noField);
    if (columns.contains('*')) return _with(project: null, aggregate: false);
    final cs = columns.map(_column).toList();
    return _with(project: [for (final c in cs) c.$1], aggregate: cs.any((c) => c.$2));
  }

  /// `group a, b`: a row per distinct set of the keys' values, for a select
  /// list that aggregates. [keys] is one key or a list of them, each a field
  /// or a path, a name the list gives a column with [Computed.as], or an
  /// expression: `group(['sym', Computed.bucket('at', '1h')])`.
  Query group(Object keys) {
    final list = keys is List ? keys.cast<Object>() : [keys];
    if (list.isEmpty) throw _refuse('group takes at least one key');
    return _with(group: list.map(_groupKey).toList());
  }

  /// `where(field, op, value)`, `where(field, spec)` or `where(condition)`,
  /// joined to the conditions before with `and`. The op is a symbol or its
  /// word: `=`, `!=`, `<`, `<=`, `>`, `>=`, `~`, `has`, `in` (a list), or
  /// `eq`, `ne`, `lt`, `gte`, `contains` (`~`, the text anywhere whatever its
  /// case), `like` (SQL's pattern, `%` and `_`) ... A null with `=` or `!=`
  /// is `is null` and `is not null`. A spec is a value (equality), null, or
  /// a map of operators; a condition a [Cond] or a map of fields.
  Query where(Object fieldOrCond, [Object? opOrSpec = _none, Object? value = _none]) =>
      _with(cond: [..._cond, _condOfArgs(fieldOrCond, opOrSpec, value)]);

  /// Everything conditioned so far, or the condition `where` would add.
  Query orWhere(Object fieldOrCond, [Object? opOrSpec = _none, Object? value = _none]) {
    final right = _condOfArgs(fieldOrCond, opOrSpec, value);
    if (_cond.isEmpty) return _with(cond: [right]);
    return _with(cond: [
      Node('or', items: [Node('and', items: _cond), right])
    ]);
  }

  static const _none = Object();

  static Node _condOfArgs(Object a, Object? b, Object? c) {
    if (identical(b, _none)) return _toNode(a);
    if (identical(c, _none)) return _fieldCond(_pathOf(a as String), b);
    return _condOf(a as String, b as String, c);
  }

  /// `near field $n [ef N] [exact]`. A [Float32List] goes to the library as its bytes.
  Query near(String field, Object? vector, {int? ef, bool exact = false}) => _with(
      near: _Vector(_identOf(field), vector, ef == null ? null : _whole(ef, 'ef'), exact),
      // `fuse` writes its two searches in the order they were first called:
      // `match` first where it came while no `near` was there.
      matchFirst: _match == null ? false : _matchFirst);

  /// `match field $n [fuzzy [N]] [prefix]`: BM25 over a `@text` index. The
  /// words are text, or a [Param] holding it. `fuzzy: 2` matches each word
  /// within the edits its length allows -- none under 5 characters, one up
  /// to 8, two from 9 -- `fuzzy: 1` one at most; `fuzzy: true` is the
  /// parser's default, two, written `fuzzy` alone; `prefix: true` matches
  /// the last word as the start of a word too, as a search box is typed
  /// into.
  ///
  ///     db.from('products').match('title', input, fuzzy: true, prefix: true).limit(10)
  Query match(String field, Object query, {Object? fuzzy, Object? prefix}) {
    final f = _identOf(field);
    if (_valueOf(query) is! String) {
      throw _refuse('match takes its words as text: ${writeJson(normalize(_valueOf(query)))}');
    }
    final String edits = switch (fuzzy) {
      null || false => '',
      true => ' fuzzy',
      int n when n >= 0 && n <= 2 => ' fuzzy $n',
      _ => throw _refuse('fuzzy is true, false or 0 to 2 edits: $fuzzy'),
    };
    if (prefix != null && prefix is! bool) throw _refuse('prefix is true or false: $prefix');
    return _with(match: (f, query, edits, prefix == true), matchFirst: _near == null ? true : _matchFirst);
  }

  /// `fuse [k N] [candidates N]`: with both [match] and [near], ranks by both.
  /// The two are written in the order they were called:
  /// `.match(...).near(...).fuse()` is `match ... near ... fuse`.
  Query fuse({int? k, int? candidates}) =>
      _with(fuse: (k == null ? null : _whole(k, 'k'), candidates == null ? null : _whole(candidates, 'candidates')));

  /// `rerank field $n [candidates N]`: reorders what [match] found by exact distance.
  Query rerank(String field, Object? vector, {int? candidates}) => _with(
      rerank: _Vector(_identOf(field), vector, candidates == null ? null : _whole(candidates, 'candidates'), false));

  /// `highlight(field)` in the select list: where the terms [match] found
  /// stand in the field's text -- `[start, end]` pairs of UTF-16 offsets,
  /// which a Dart `String` indexes by -- or, given [pre] and [post], the
  /// text with each mark between them. The text is not escaped. Answers
  /// under `highlight(field)`, after the fields [select] named.
  ///
  ///     db.from('docs').select(['title']).highlight('body', pre: '<mark>', post: '</mark>')
  ///         .match('body', text)
  Query highlight(String field, {Object? pre, Object? post}) {
    final (p, q) = _tags(pre, post, 'highlight');
    return _mark(_Mark(_identOf(field), null, null, p, q));
  }

  /// `snippet(field, words)`: the window of [words] words around the
  /// densest marks, `{text, marks}` -- or the marked text, given [pre] and
  /// [post] -- with [ellipsis] where it leaves text out. Answers under
  /// `snippet(field)`.
  Query snippet(String field, int words, {Object? ellipsis, Object? pre, Object? post}) {
    final f = _identOf(field);
    final n = _whole(words, 'snippet words');
    final (p, q) = _tags(pre, post, 'snippet');
    if (n == 0) throw _refuse('snippet shows at least one word');
    final e = ellipsis == null ? null : _textOf(ellipsis, 'snippet ellipsis');
    return _mark(_Mark(f, n, e, p, q));
  }

  Query _mark(_Mark mark) {
    // Each answers under its label, and a row holds a name once.
    if (_marks.any((m) => m.kind == mark.kind && m.field == mark.field)) {
      throw _refuse('${mark.kind}(${mark.field}) is asked twice');
    }
    return _with(marks: [..._marks, mark]);
  }

  /// `facet field [top N]`: each value the field -- or a path into a json
  /// field -- holds over every row the query matches, not only the page,
  /// and how many rows hold it, most first; [top] keeps the commonest. The
  /// counts come back beside the rows: [answer]'s [Answer.facets], and
  /// [rows]'s [Rows.facets].
  ///
  ///     db.from('products').match('title', 'phone').where('price', '<', 500)
  ///         .facet('brand', top: 10).facet('color').limit(20)
  ///
  /// [ranges] counts the rows in each range of numbers from one bound up to
  /// the next, every range in order, its value `[from, to]`; [disjunctive]
  /// -- `true` or `false` -- counts as if the filter's own conditions on the
  /// field were not there, so the other values a shopper could add are
  /// counted too. Both are taken as any value, as the JS builder takes
  /// them, so one of another type is refused by its message.
  Query facet(String field, {int? top, List<Object?>? ranges, Object? disjunctive}) {
    final f = _pathOf(field);
    final n = top == null ? null : _whole(top, 'facet top');
    if (n == 0) throw _refuse('facet $f top 0 answers nothing');
    if (_facets.any((g) => g.$1 == f)) throw _refuse('facet $f is asked twice');
    List<String>? bounds;
    if (ranges != null) {
      // The engine's rule, refused before anything is sent.
      var ok = n == null && ranges.length >= 2;
      for (var i = 0; ok && i < ranges.length; i++) {
        final b = ranges[i];
        ok = b is num && b.isFinite && (i == 0 || b > (ranges[i - 1] as num));
      }
      if (!ok) {
        throw _refuse(
            'facet $f ranges takes 2 to 10 001 numbers, each above the one before, and no top: every range answers, in order');
      }
      bounds = [for (final b in ranges) _jsNumber(b as num)];
    }
    if (disjunctive != null && disjunctive is! bool) throw _refuse('facet $f disjunctive is true or false');
    return _with(facets: [..._facets, (f, n, bounds, disjunctive == true)]);
  }

  /// `lookup name on child [= parent] ...`: each row's children, attached to
  /// it. [on] names the child's field, [parentKey] the parent's (`id` unless
  /// given) -- each a [String], or a [List] of them for a key over several
  /// fields, a field of each side for each part: `on: ['org', 'order'],
  /// parentKey: ['org', 'id']`. The rest binds to the looked-up collection,
  /// and [limit] counts children per parent. [required] drops a parent no
  /// child matches. Called again, it chains onto the collection the call
  /// before named.
  ///
  /// [select] may aggregate, as the query's own list does -- `'count(*)'`,
  /// `'sum(total)'`, a [Computed] -- each parent's children folded, one row
  /// a parent, or with [group] one a group, ordered and paged a parent at a
  /// time; ungrouped, [order], [limit] and [offset] pick the children
  /// folded. A query whose list aggregates hangs a lookup off its groups,
  /// [parentKey] a column.
  Query lookup(String name,
      {required Object? on,
      Object? parentKey,
      List<Object>? select,
      Object? group,
      Object? where,
      bool required = false,
      List<SortKey> order = const [],
      int? limit,
      int? offset}) {
    final names = _namesOf(on) ?? const [];
    if (names.isEmpty || names[0].isEmpty) throw _refuse('lookup needs `on`: the child field holding the key');
    final child = [for (final f in names) _identOf(f)];
    final parent = [for (final f in _namesOf(parentKey) ?? const <String>[]) _identOf(f)];
    // One child field alone pairs with `id` unless named; several, each with its own.
    if ((child.length > 1 || parentKey != null) && parent.length != child.length) {
      throw _refuse('lookup pairs ${child.length} child fields with ${parent.length} parent fields');
    }
    if (select != null && select.isEmpty) throw _refuse(_noField);
    final cs = select == null || select.contains('*') ? null : select.map(_column).toList();
    final aggregate = cs?.any((c) => c.$2) ?? false;
    List<Object>? keys;
    if (group != null) {
      final list = group is List ? group.cast<Object>() : [group];
      if (list.isEmpty) throw _refuse('group takes at least one key');
      keys = list.map(_groupKey).toList();
      // The engine refuses it too; failing here never sends a query.
      if (!aggregate) {
        final text = keys.map((k) => k is Computed ? k._sql : k as String).join(', ');
        throw _refuse("group $text needs an aggregate in select: 'count(*)'");
      }
    }
    // A level selects its children's fields, or aggregates of them.
    if (!aggregate && cs != null && cs.any((c) => c.$1 is Computed)) {
      throw _refuse("a lookup selects its children's fields, or aggregates of them");
    }
    final level = _Level(
      _identOf(name, 'collection'),
      child,
      parent,
      cs == null ? null : [for (final c in cs) c.$1],
      keys,
      where == null ? const [] : [_toNode(where)],
      required,
      // Over groups a key may name an aggregate of the list.
      [for (final k in order) _Key(_columnName(k.field).$1, _direction(k.direction), _collation(k.collate))],
      limit == null ? null : _whole(limit, 'limit'),
      offset == null ? 0 : _whole(offset, 'offset'),
    );
    return _with(lookups: [..._lookups, level]);
  }

  /// `order field asc|desc`: each call adds a key, the next deciding where
  /// the one before ties. A key may be an expression over the row --
  /// `order(Computed.expr('n * 2'), 'desc')`,
  /// `order(Computed.distance('loc', point))` -- its values bound where the
  /// order stands in the text, rows tied on every key going in id order; it
  /// orders the rows an update or a delete picks too. `collate: 'tr'` puts
  /// text in Turkish order, `'und'` in Unicode's root order.
  Query order(Object field, [String direction = 'asc', String? collate]) {
    // Over groups a key may be an aggregate of the list, by its name.
    final (key, _) = _column(field);
    if (key is Computed && key._name != null) {
      throw _refuse('an order key is an expression or a name: order by ${key._name} itself, without as');
    }
    final asc = _direction(direction), collation = _collation(collate);
    return _with(order: [
      ..._order,
      key is Computed ? _Key('', asc, collation, key) : _Key(key as String, asc, collation),
    ]);
  }

  /// How many rows come back.
  Query limit(int n) => _with(limit: _whole(n, 'limit'));

  /// How many rows are passed over first.
  Query offset(int n) => _with(offset: _whole(n, 'offset'));

  /// `require n` on a read: the rows it answers, after [limit], must number
  /// n, or it is refused (412, unmet) and the batch it is in put back, as a
  /// write's `require` is -- a checkout's guard on a read. [reason] says why,
  /// `require n else '<reason>'`: the exception's [FennecException.reason],
  /// by which a caller tells "no such coupon" from another refusal where
  /// [FennecException.at] moves with every statement put in front --
  /// `require(1, reason: 'no such coupon')`. Written into the text, as the
  /// count is, never a parameter: 1 to 200 bytes of UTF-8.
  Query require(int n, {String? reason}) => _with(require: _requireClause(n, reason));

  // ------------------------------------------------------------ the text

  /// The statement and its parameters, as they would be run.
  Statement toFennecQL() {
    final params = <Object?>[];
    return (text: _text(_binder(params)), params: params);
  }

  // A [Param] takes its `$n` at its first use, and every use after writes
  // that one, by the object: two params of one value stay two parameters.
  static _Bind _binder(List<Object?> params) {
    final once = Map<Param, String>.identity();
    return (v, [what = 'value']) {
      if (v is Param) {
        return once.putIfAbsent(v, () {
          params.add(normalize(v.value, what));
          return '\$${params.length}';
        });
      }
      params.add(normalize(v, what));
      return '\$${params.length}';
    };
  }

  String _text(_Bind bind) {
    // The engine refuses each of these too; failing here runs nothing.
    if (_group != null && !_aggregate) {
      final keys = _group.map((k) => k is Computed ? k._sql : k).join(', ');
      throw _refuse("group $keys needs an aggregate in select: 'count(*)'");
    }
    if (_aggregate) {
      // Ungrouped, order, limit and offset pick the rows folded; a lookup
      // hangs off the groups, keyed by a column. Beside them match is a
      // filter: the rows it finds are folded.
      final clash = _near != null
          ? 'near'
          : _count && _group == null
              ? 'count'
              : null;
      if (clash != null) throw _refuse('aggregates cannot be combined with $clash');
      if (_group == null && _require.isNotEmpty) {
        throw _refuse('require counts the rows a query answers, and an aggregate answers one');
      }
    }
    if (_marks.isNotEmpty) {
      final what = _marks[0].kind;
      if (_match == null) throw _refuse('$what needs match: it marks the terms match found');
      if (_aggregate) throw _refuse("$what marks a row's text; aggregates answer groups");
    }
    if (_facets.isNotEmpty) {
      if (_near != null) {
        throw _refuse(
            'facet counts the rows a filter or match selects, and near ranks every row: ask the facets without near');
      }
      if (_aggregate) throw _refuse('facet cannot be combined with aggregates: group counts by value');
    }
    if (_rerank != null && _match == null) throw _refuse('rerank needs match: it reorders what match found');
    if (_match != null && _near != null && _fuse == null) {
      throw _refuse('match and near cannot be combined: both order the result; fuse() ranks by both');
    }
    if (_fuse != null && (_match == null || _near == null)) {
      throw _refuse('fuse combines match and near: the query needs both');
    }
    if (_fuse != null && _rerank != null) {
      throw _refuse('fuse and rerank are two ways to use a vector with match: pick one');
    }
    if (_lookups.isNotEmpty) {
      final clash = _near != null
          ? 'near'
          : _match != null
              ? 'match'
              : _rerank != null
                  ? 'rerank'
                  : null;
      if (clash != null) throw _refuse('lookup cannot be combined with $clash');
      if (_count && !_lookups[0].required) {
        throw _refuse('count cannot be used with lookup unless it is required: there is nothing to attach children to');
      }
      if (_lookups.length > _maxLookupDepth) {
        throw _refuse('lookup chained too deep: at most $_maxLookupDepth levels');
      }
      final seen = [collection];
      for (final l in _lookups) {
        if (seen.contains(l.collection)) {
          throw _refuse('${l.collection} cannot look itself up: both sides would answer to the same name');
        }
        seen.add(l.collection);
      }
    }
    if (_count) {
      // Beside count, match is a filter: it counts the rows it finds.
      final extra = _extraClause(counts: true) ?? (_require.isNotEmpty ? 'require' : null);
      if (extra != null) throw _refuse('count cannot be used with `$extra`');
    }

    final sql = StringBuffer('get $collection');
    // The marks after the fields `select` named, or after every field, each
    // binding its ellipsis and tags in the order written.
    final items = [for (final m in _marks) _markText(m, bind)];
    // The list's values are bound after the marks', as the JS builder binds
    // them: a parameter is named by its number, so either order reads alike.
    final cols = _project?.map((c) => _columnText(c, bind)).toList();
    final select = [
      ...?cols ?? (items.isEmpty ? null : const ['*']),
      ...items
    ];
    if (select.isNotEmpty) sql.write(' select ${select.join(', ')}');
    final w = _whereOf(_cond, bind);
    if (w != null) sql.write(' where $w');
    if (_group != null) sql.write(' group ${_group.map((k) => _columnText(k, bind)).join(', ')}');
    void nearText() {
      if (_near == null) return;
      sql.write(' near ${_near.field} ${bind(_near.vector, _near.field)}');
      if (_near.n != null) sql.write(' ef ${_near.n}');
      if (_near.exact) sql.write(' exact');
    }

    // Before `match` unless `match` was called first: a `fuse` reads both
    // ways, and the text keeps the chain's order.
    final matchFirst = _match != null && _matchFirst;
    if (!matchFirst) nearText();
    if (_match case (final f, final q, final edits, final prefix)) {
      sql.write(' match $f ${bind(q)}$edits');
      if (prefix) sql.write(' prefix');
    }
    if (matchFirst) nearText();
    if (_rerank != null) {
      sql.write(' rerank ${_rerank.field} ${bind(_rerank.vector, _rerank.field)}');
      if (_rerank.n != null) sql.write(' candidates ${_rerank.n}');
    }
    if (_fuse != null) {
      sql.write(' fuse');
      if (_fuse.$1 != null) sql.write(' k ${_fuse.$1}');
      if (_fuse.$2 != null) sql.write(' candidates ${_fuse.$2}');
    }
    _orderText(sql, _order, bind);
    if (_limit != null) sql.write(' limit ${bind(_limit)}');
    if (_offset > 0) sql.write(' offset ${bind(_offset)}');
    // Before a lookup, whose clauses are the children's.
    sql.write(_require);
    if (_count) sql.write(' count');
    if (_facets.isNotEmpty) {
      sql.write(' facet ${_facets.map((f) => [
            f.$1,
            if (f.$2 != null) ' top ${bind(f.$2)}',
            if (f.$3 != null) ' ranges [${f.$3!.join(', ')}]',
            if (f.$4) ' disjunctive',
          ].join()).join(', ')}');
    }
    // Terminal, so every clause after it is the child's -- and last, so its
    // parameters come after the parent's.
    for (final l in _lookups) {
      String side(List<String> names) => names.length > 1 ? '(${names.join(', ')})' : names[0];
      sql.write(' lookup ${l.collection} on ${side(l.on)}');
      if (l.parent.isNotEmpty) sql.write(' = ${side(l.parent)}');
      if (l.required) sql.write(' required');
      if (l.project != null) sql.write(' select ${l.project!.map((c) => _columnText(c, bind)).join(', ')}');
      final lw = _whereOf(l.cond, bind);
      if (lw != null) sql.write(' where $lw');
      if (l.group != null) sql.write(' group ${l.group!.map((k) => _columnText(k, bind)).join(', ')}');
      _orderText(sql, l.order, bind);
      if (l.limit != null) sql.write(' limit ${bind(l.limit)}');
      if (l.offset > 0) sql.write(' offset ${bind(l.offset)}');
    }
    return sql.toString();
  }

  static String _markText(_Mark m, _Bind bind) {
    final s = StringBuffer('${m.kind}(${m.field}');
    if (m.words != null) s.write(', ${m.words}');
    // A snippet's tags come after its ellipsis: tags alone bind '' for it.
    if (m.ellipsis != null || (m.words != null && m.pre != null)) s.write(', ${bind(m.ellipsis ?? '')}');
    if (m.pre != null) s.write(', ${bind(m.pre)}, ${bind(m.post)}');
    return (s..write(')')).toString();
  }

  static void _orderText(StringBuffer sql, List<_Key> keys, _Bind bind) {
    for (var i = 0; i < keys.length; i++) {
      final k = keys[i];
      sql.write(i == 0 ? ' order ' : ', ');
      sql.write(k.expr == null ? k.field : _exprText(k.expr!, bind, 'order'));
      if (k.collate != null) sql.write(' collate ${k.collate}');
      sql.write(k.asc ? ' asc' : ' desc');
    }
  }

  // The text as the inner query of an `in`, its values bound by the binder
  // of the query around it.
  String _inner(_Bind bind) {
    // One column is the list; the engine refuses the rest too.
    if (_project?.length != 1 || _count || _lookups.isNotEmpty || _marks.isNotEmpty || _facets.isNotEmpty) {
      throw _refuse("an inner query of `in` selects exactly one column: from('$collection').select('id')");
    }
    if (_require.isNotEmpty) throw _refuse('an inner query of `in` takes no require: the query around it does');
    return _text(bind);
  }

  static String? _whereOf(List<Node> cond, _Bind bind) {
    final root = _prune(Node('and', items: cond));
    return root == null ? null : _render(root, bind);
  }

  String? _extraClause({bool picks = false, bool counts = false}) => _near != null
      ? 'near'
      : _match != null && !counts
          ? 'match'
          : _rerank != null
              ? 'rerank'
              : _order.isNotEmpty && !picks
                  ? 'order'
                  : _limit != null && !picks
                      ? 'limit'
                      : _offset > 0
                          ? 'offset'
                          : _project != null
                              ? 'select'
                              : null;

  // Near, offset, select mean something only to a read; dropped from a
  // write, offset(1).delete() would delete from the first row. Order and
  // limit pick the rows an update or a delete writes.
  void _assertPlain(String verb) {
    if (_require.isNotEmpty) throw _refuse('$verb takes require as its option: $verb(..., { require: n })');
    final extra = _extraClause(picks: verb == 'update' || verb == 'delete');
    if (extra != null) throw _refuse('$verb cannot be used with `$extra`');
    if (_lookups.isNotEmpty) throw _refuse('$verb cannot be used with `lookup`');
    if (_facets.isNotEmpty) throw _refuse('$verb cannot be used with `facet`');
    if ((verb == 'insert' || verb == 'upsert') && _cond.isNotEmpty) throw _refuse('$verb cannot be used with `where`');
  }

  // An update or delete of every row is too easy to do by accident and
  // cannot be undone: it has to be asked for, with all. A limit bounds it.
  String _requireFilter(String verb, bool all, _Bind bind) {
    final w = _whereOf(_cond, bind);
    if (w != null) return ' where $w';
    if (all || _limit != null) return '';
    throw _refuse('an unfiltered $verb covers the whole collection; if you mean it, $verb({ all: true })');
  }

  // `require n`: the write is refused, and put back whole, unless it
  // wrote exactly n rows -- a check and its write in one statement. A
  // number written in, never a parameter: the count is what the statement
  // guards, a constant of the code, where a page's `limit` and `offset`
  // change with each request and go as parameters.
  static String _requireClause(int? n, [String? reason]) {
    if (n == null) {
      if (reason != null) throw _refuse('a reason says why a require refused, and goes with one');
      return '';
    }
    if (n < 0) throw _refuse('require takes a count of rows, a whole number from 0 (got $n)');
    return ' require $n${_reasonClause(reason)}';
  }

  // ` else '<reason>'` for a require's reason: written into the text, a
  // quote doubled and a backslash escaped, as FennecQL takes it -- never a
  // parameter, as the count is not: it is the statement's own words, which
  // a caller tells one refusal from another by. 1 to 200 bytes of UTF-8, as
  // the parser holds it: bytes, not code units, so 'ş' counts two. No
  // backtick: the refusal quotes its statement with them, and the reason is
  // read back as its words up to the first "(`".
  static String _reasonClause(String? reason) {
    if (reason == null) return '';
    if (reason.isEmpty || utf8.encode(reason).length > 200) {
      throw _refuse("a require's reason is a text of 1 to 200 bytes");
    }
    if (reason.contains('`')) throw _refuse("a require's reason holds no backtick");
    return " else '${reason.replaceAll(r'\', r'\\').replaceAll("'", "''")}'";
  }

  // An update's or a delete's ` order ... limit $n returning ...`: the rows
  // it picks, and whether it answers them, under the fields named -- `*`
  // for every one.
  String _pick(List<String>? returning, _Bind bind) {
    final sql = StringBuffer();
    _orderText(sql, _order, bind);
    if (_limit != null) sql.write(' limit ${bind(_limit)}');
    return (sql..write(_returningClause(returning))).toString();
  }

  // ` returning ...` for a write's [returning]: the fields named, each a
  // field or a path, or `*` for every one.
  static String _returningClause(List<String>? returning) {
    if (returning == null) return '';
    if (returning.isEmpty) throw _refuse('returning names the fields it answers, or * for every one');
    if (returning.contains('*')) {
      if (returning.length > 1) throw _refuse('returning * answers every field: it takes no other');
      return ' returning *';
    }
    return ' returning ${returning.map(_pathOf).join(', ')}';
  }

  static String _renderDoc(Object? doc, _Bind bind, {bool insert = false}) {
    if (doc is! Map) throw _refuse('expected a document object');
    if (doc.isEmpty) throw _refuse('cannot write an empty document');
    return '{${doc.entries.map((e) {
      final key = _pathOf(e.key.toString());
      return '$key: ${_value(key, e.value, bind, insert)}';
    }).join(', ')}}';
  }

  /// A document's value: [Computed]'s text, or a parameter.
  static String _value(String key, Object? v, _Bind bind, bool insert) {
    if (v is! Computed) return bind(v, key);
    if (v._sql == null) {
      if (insert) throw _refuse('inc() reads the row it changes: use it in update (field: $key)');
      return 'coalesce($key, 0) + ${bind(v._by)}';
    }
    return _exprText(v, bind, key);
  }

  /// The `put` of a document -- a map of fields, in its order -- or a list of
  /// them, not run. [ifAbsent]: `put ... if absent`, which passes over a
  /// document whose id or `@unique` value a row holds and counts only what
  /// it wrote -- a lock taken, or not, in one statement. [require]: refused,
  /// and nothing written, unless it wrote exactly that many rows; [reason]
  /// says why (`require n else '<reason>'`), the exception's
  /// [FennecException.reason], by which a caller tells "liked already" from
  /// another refusal where [FennecException.at] moves with every statement
  /// put in front -- written into the text, never a parameter, as the count
  /// is not. [returning]: the rows written answered, ids and all
  /// ([insertReturning]).
  Statement toInsert(Object docs, {bool ifAbsent = false, int? require, String? reason, List<String>? returning}) =>
      _put('put', docs, ifAbsent, require, reason, returning);

  /// The `insert` of a document or a list of them, not run: one naming an id
  /// a row holds is refused -- 409, [FennecCode.duplicate] -- and the
  /// statement, a block of one, put back whole, where [toInsert]'s `put`
  /// writes over that row. [require], [reason] and [returning] as
  /// [toInsert]'s; it takes no `ifAbsent`, which passes over a held id where
  /// this refuses one.
  Statement toInsertNew(Object docs, {int? require, String? reason, List<String>? returning}) =>
      _put('insert', docs, false, require, reason, returning);

  // Both are checked as an insert: the same clauses refused, in the same words.
  Statement _put(String verb, Object docs, bool ifAbsent, int? require, String? reason, List<String>? returning) {
    _assertPlain('insert');
    final list = docs is List ? docs : [docs];
    if (list.isEmpty) throw _refuse('cannot write an empty document list');
    final params = <Object?>[];
    final bind = _binder(params);
    final body = list.map((d) => _renderDoc(d, bind, insert: true)).join(', ');
    final absent = ifAbsent ? ' if absent' : '';
    final tail = _returningClause(returning) + _requireClause(require, reason);
    return (text: '$verb $collection ${list.length == 1 ? body : '[$body]'}$absent$tail', params: params);
  }

  /// The `set` of the rows the filter names, not run; with no filter it is
  /// refused unless [all] or a limit bounds it; with [require], refused
  /// unless it set exactly that many rows, and [reason] as [toInsert]'s:
  /// `require: 1, reason: 'insufficient funds'`. [order] and [limit] before
  /// it pick the rows it writes -- the page a `get` with them answers -- and
  /// [returning] answers them as written, the fields named or `*` for every
  /// one: a job queue's claim ([updateReturning]).
  Statement toUpdate(Object patch, {bool all = false, int? require, String? reason, List<String>? returning}) {
    _assertPlain('update');
    final params = <Object?>[];
    final bind = _binder(params);
    final body = _renderDoc(patch, bind);
    final filter = _requireFilter('update', all, bind);
    return (
      text: 'set $collection $body$filter${_pick(returning, bind)}${_requireClause(require, reason)}',
      params: params,
    );
  }

  /// The upsert, `put ... if absent else set {patch}`, not run: a document
  /// whose id or first `@unique` value a row holds sets that row by [patch]
  /// -- an update's, [Computed.inc] and [Computed.expr] with it, and in an
  /// expression `new.f` the document's own `f` -- and every other one is
  /// inserted. The documents' parameters come first, then the patch's;
  /// [require], [reason] and [returning] as [toInsert]'s.
  Statement toUpsert(Object docs, Object patch, {int? require, String? reason, List<String>? returning}) {
    _assertPlain('upsert');
    final list = docs is List ? docs : [docs];
    if (list.isEmpty) throw _refuse('cannot write an empty document list');
    final params = <Object?>[];
    final bind = _binder(params);
    final body = list.map((d) => _renderDoc(d, bind, insert: true)).join(', ');
    final set = _renderDoc(patch, bind);
    final tail = _returningClause(returning) + _requireClause(require, reason);
    return (
      text: 'put $collection ${list.length == 1 ? body : '[$body]'} if absent else set $set$tail',
      params: params,
    );
  }

  /// The `del` of the rows the filter names, not run; with no filter it is
  /// refused unless [all] or a limit bounds it; with [require], refused
  /// unless it deleted exactly that many rows, and [reason] as [toInsert]'s.
  /// [order], [limit] and [returning] as [toUpdate]'s, the rows answered as
  /// they were: a pop.
  Statement toDelete({bool all = false, int? require, String? reason, List<String>? returning}) {
    _assertPlain('delete');
    final params = <Object?>[];
    final bind = _binder(params);
    final filter = _requireFilter('delete', all, bind);
    return (
      text: 'del $collection$filter${_pick(returning, bind)}${_requireClause(require, reason)}',
      params: params,
    );
  }

  // ------------------------------------------------------------- running

  // A statement through what the query is bound to: a read -- a `get`, an
  // `explain` -- through its reads' where it has one.
  Future<Answer> _run(Statement s, {bool read = false}) {
    final exec = read ? _read ?? _exec : _exec;
    if (exec == null) {
      throw _refuse('query is not bound to a connection: use db.from(...) (toFennecQL() if you only want the text)');
    }
    return exec(s.text, s.params);
  }

  /// Runs the query and hands back its rows -- with what [facet] counted
  /// as their [Rows.facets].
  Future<Rows> rows() async => (await _run(toFennecQL(), read: true)).rows;

  /// Runs the query and hands back its whole answer: the rows, their
  /// columns, and the facets beside them.
  Future<Answer> answer() => _run(toFennecQL(), read: true);

  /// The first row with `limit 1`, or null; an ungrouped aggregate's one row
  /// as it is. An aggregate this release does not know, written through
  /// [Computed.expr], is read with [rows]: a limit over one picks the rows it
  /// folds.
  Future<Map<String, Object?>?> first() async {
    // A limit over an ungrouped aggregate picks the rows it folds --
    // `select(['count(*)'])` under `limit 1` counted one -- so its one row is
    // asked for as it is.
    final r = await (_aggregate && _group == null ? this : limit(1)).rows();
    return r.isEmpty ? null : r.first;
  }

  /// How many rows match: `get ... count`, no row decoded.
  Future<int> count() async {
    final r = await _with(count: true).rows();
    return r.isEmpty ? 0 : r.first['count'] as int;
  }

  /// The path the query took, a line a step; the query runs to tell.
  Future<List<String>> explain() async {
    final s = toFennecQL();
    final r = await _run((text: 'explain ${s.text}', params: s.params), read: true);
    return [for (final row in r.rows) row['plan'] as String? ?? ''];
  }

  /// Puts a document -- a map of fields -- or a list of them: how many it
  /// wrote, which with [ifAbsent] leaves out those already held. None is no
  /// statement. [require]: refused ([FennecCode.unmet]) unless it wrote
  /// exactly that many; [reason] beside it, what the exception's
  /// [FennecException.reason] says. In a synced database the count is the
  /// device's: a document the server alone passes over is counted, and taken
  /// back once the server answers.
  Future<int> insert(Object docs, {bool ifAbsent = false, int? require, String? reason}) async {
    if (docs is List && docs.isEmpty) return 0;
    return (await _run(toInsert(docs, ifAbsent: ifAbsent, require: require, reason: reason))).affected;
  }

  /// Inserts a document or a list of them, refused whole (409,
  /// [FennecCode.duplicate]) where one names an id a row holds: a row made
  /// once, never written over, where [insert] puts over it. How many it
  /// wrote; none is no statement. [require] and [reason] as [insert]'s. On a
  /// sync replica the id is refused here, before anything is sent, and one
  /// only the server holds is its 409, the rows put back.
  Future<int> insertNew(Object docs, {int? require, String? reason}) async {
    if (docs is List && docs.isEmpty) return 0;
    return (await _run(toInsertNew(docs, require: require, reason: reason))).affected;
  }

  /// Inserts each document, or, where a row holds its id or `@unique`
  /// value, sets that row by [patch] --
  /// `upsert({'key': k, 'n': 1}, {'n': Computed.expr('n + new.n')})`: the
  /// rows it set and made together. None is no statement.
  Future<int> upsert(Object docs, Object patch, {int? require, String? reason}) async {
    if (docs is List && docs.isEmpty) return 0;
    return (await _run(toUpsert(docs, patch, require: require, reason: reason))).affected;
  }

  /// Sets the patch's fields on the rows the filter names; with no filter it
  /// is refused unless [all]; with [require], refused ([FennecCode.unmet])
  /// unless it set exactly that many, the exception's
  /// [FennecException.reason] the [reason] beside it:
  /// `update({'balance': Computed.inc(-5)}, require: 1, reason: 'insufficient funds')`.
  Future<int> update(Object patch, {bool all = false, int? require, String? reason}) async =>
      (await _run(toUpdate(patch, all: all, require: require, reason: reason))).affected;

  /// Deletes the rows the filter names; with no filter it is refused unless
  /// [all]; with [require], refused ([FennecCode.unmet]) unless it deleted
  /// exactly that many, the exception's [FennecException.reason] the
  /// [reason] beside it.
  Future<int> delete({bool all = false, int? require, String? reason}) async =>
      (await _run(toDelete(all: all, require: require, reason: reason))).affected;

  /// [update] that answers the rows it set, as written, under the fields
  /// named -- `*` every one. With [order] and [limit] a job queue's claim:
  /// `from('jobs').where(Cond.raw('run_at <= now()')).order('run_at').limit(10)
  /// .updateReturning({'owner': me, 'run_at': Computed.expr('now() + ?', [30000]),
  /// 'attempts': Computed.inc(1)})`.
  Future<Rows> updateReturning(Object patch,
          {List<String> returning = const ['*'], bool all = false, int? require, String? reason}) async =>
      (await _run(toUpdate(patch, all: all, require: require, reason: reason, returning: returning))).rows;

  /// [delete] that answers the rows it deleted, as they were: a pop.
  Future<Rows> deleteReturning(
          {List<String> returning = const ['*'], bool all = false, int? require, String? reason}) async =>
      (await _run(toDelete(all: all, require: require, reason: reason, returning: returning))).rows;

  /// [insert] that answers the rows it wrote, ids and all, in the
  /// documents' order, under the fields named -- `*` every one:
  /// `from('orders').insertReturning({'item': 'tea'}, returning: ['id'])`.
  Future<Rows> insertReturning(Object docs,
      {List<String> returning = const ['*'], bool ifAbsent = false, int? require, String? reason}) async {
    if (docs is List && docs.isEmpty) return const Rows([]);
    return (await _run(toInsert(docs, ifAbsent: ifAbsent, require: require, reason: reason, returning: returning)))
        .rows;
  }

  /// [insertNew] that answers the rows it wrote, ids and all, in the
  /// documents' order, under the fields named -- `*` every one.
  Future<Rows> insertNewReturning(Object docs,
      {List<String> returning = const ['*'], int? require, String? reason}) async {
    if (docs is List && docs.isEmpty) return const Rows([]);
    return (await _run(toInsertNew(docs, require: require, reason: reason, returning: returning))).rows;
  }

  /// [upsert] that answers the rows it set and made, as written, in the
  /// documents' order.
  Future<Rows> upsertReturning(Object docs, Object patch,
      {List<String> returning = const ['*'], int? require, String? reason}) async {
    if (docs is List && docs.isEmpty) return const Rows([]);
    return (await _run(toUpsert(docs, patch, require: require, reason: reason, returning: returning))).rows;
  }
}

// A named statement's name: ASCII letters, digits and `_`, a letter first, at
// most 59 bytes -- the engine's rule (`named::valid_name`), a path segment
// with nothing to escape. The name is the one thing of a call written into
// its text, so this is its injection boundary.
final _statementName = RegExp(r'^[A-Za-z][A-Za-z0-9_]{0,58}$');

/// A call of a named statement: `call <name> $1`, its arguments the one
/// parameter -- a map of values by name -- and, given [claims], `as $2`:
/// the claims the call is made with, which only the server's own token (or
/// an embedder, locally) may say; a scoped token's are its token's. Not
/// bound to a collection nor a connection: for the text and parameters
/// alone, [toCall], which is what [Fennec.callStatement] and
/// [FennecRemote.callStatement] run.
///
/// ```dart
/// Call('transfer', args: {'from': 1, 'to': 2, 'amount': 300}).toCall();
/// // (text: 'call transfer $1', params: [{from: 1, to: 2, amount: 300}])
/// ```
///
/// No [args] is a statement of none, `call stamp`; an empty map is still one
/// argument, `call stamp $1`. The values are parameters as a query's are --
/// a [DateTime] its ISO text, a [Float32List] its numbers -- and never the
/// text. The arguments and the claims are taken as they are when the call is
/// made, so the map handed in may change after. Anything but a map (or null)
/// is refused as the JS builder refuses it, [FennecCode.builder].
class Call {
  /// The statement's name.
  final String name;
  final Map<String, Object?>? _args;
  final Map<String, Object?>? _claims;

  Call._(this.name, this._args, this._claims);

  /// `call [name]`, with [args] and [claims] maps, or null for none. `name`
  /// is checked: letters, digits and `_`, a letter first, 59 bytes at most.
  factory Call(String name, {Object? args, Object? claims}) {
    if (!_statementName.hasMatch(name)) throw _refuse('invalid statement name: ${_quote(name)}');
    return Call._(name, _given(args, 'arguments'), _given(claims, 'claims'));
  }

  // A call's arguments or claims: an object of values by name, or none.
  static Map<String, Object?>? _given(Object? v, String what) => switch (v) {
        null => null,
        Map() => normalize(v, what.substring(0, what.length - 1)) as Map<String, Object?>,
        _ => throw _refuse("a call's $what are an object of values by name"),
      };

  /// The call's FennecQL and its parameters, as they would be run -- what
  /// [FennecRemote.batch] takes beside a query's [Query.toFennecQL].
  Statement toCall() {
    final params = <Object?>[];
    final bind = Query._binder(params);
    final args = _args, claims = _claims;
    return (
      text: 'call $name${args == null ? '' : ' ${bind(args)}'}${claims == null ? '' : ' as ${bind(claims)}'}',
      params: params,
    );
  }
}
