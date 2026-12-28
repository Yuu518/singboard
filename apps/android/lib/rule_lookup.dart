final ruleConditionPattern = RegExp(
  r'([a-z_]+)=(\[.+?\]|.+?)(?=\s+[a-z_]+=|$)',
);

const ruleDestinations = {
  'domain',
  'domain_suffix',
  'domain_keyword',
  'domain_regex',
  'ip_cidr',
  'ip_is_private',
};

bool _regexList(String raw) {
  final body = raw.substring(1, raw.length - 1);
  if (!body.contains(RegExp(r'\s'))) return false;
  final inner = body.replaceFirst(RegExp(r'^\^'), '');
  if (inner.contains(RegExp(r'[\^$(|\[+*]')) || inner.contains(r'\.')) return true;
  if (body.startsWith('^') || inner.contains(r'\-')) return false;
  return !inner.split(RegExp(r'\s+')).every((v) =>
      (v.length >= 3 && v[1] == '-') || const {r'\w', r'\d', r'\s'}.contains(v));
}

List<String> splitRuleValues(String raw, {String? key}) {
  if (raw.startsWith('[') &&
      raw.endsWith(']') &&
      (key != 'domain_regex' || _regexList(raw))) {
    return raw
        .substring(1, raw.length - 1)
        .split(RegExp(r'\s+'))
        .where((s) => s.isNotEmpty)
        .toList();
  }
  return [raw];
}

List<(String?, String)> splitRuleTerms(String payload) {
  final trimmed = payload.trim();
  if (trimmed.isEmpty) return const [];
  final out = <(String?, String)>[];
  var start = 0;
  var depth = 0;
  var inClass = false;
  String? op;
  for (var i = 0; i < trimmed.length; i++) {
    final c = trimmed[i];
    if (c == '\\') {
      i++;
    } else if (c == '[') {
      inClass = true;
    } else if (c == ']') {
      inClass = false;
    } else if (!inClass && c == '(') {
      depth++;
    } else if (!inClass && c == ')' && depth > 0) {
      depth--;
    } else if (depth == 0 && !inClass && c == ' ') {
      final and = trimmed.startsWith(' && ', i);
      if (!and && !trimmed.startsWith(' || ', i)) continue;
      out.add((op, trimmed.substring(start, i)));
      op = and ? '且' : '或';
      start = i + 4;
      i += 3;
    }
  }
  if (start < trimmed.length) out.add((op, trimmed.substring(start)));
  return out;
}

Map<Map<String, dynamic>, bool?> ruleDecisions(
  List<Map<String, dynamic>> rules,
  List<dynamic> values,
) {
  if (rules.length != values.length) throw StateError('规则查询结果已失效');
  return Map<Map<String, dynamic>, bool?>.identity()
    ..addEntries(Iterable.generate(rules.length, (i) => MapEntry(rules[i], values[i] as bool?)));
}

Iterable<String> ruleSetTags(String payload, [int depth = 0]) sync* {
  if (depth >= 32) return;
  for (final (_, raw) in splitRuleTerms(payload)) {
    final term = raw.trim();
    final group = term.startsWith('!') ? term.substring(1) : term;
    if (group.startsWith('(') && group.endsWith(')')) {
      yield* ruleSetTags(group.substring(1, group.length - 1), depth + 1);
      continue;
    }
    for (final match in ruleConditionPattern.allMatches(term)) {
      if (match.group(1) == 'rule_set') yield* splitRuleValues(match.group(2)!);
    }
  }
}

Map<Map<String, dynamic>, List<String>> ruleReferences(
  List<Map<String, dynamic>> rules,
  List<dynamic> values,
) {
  if (rules.length != values.length) throw StateError('规则查询结果已失效');
  return Map<Map<String, dynamic>, List<String>>.identity()
    ..addEntries(Iterable.generate(rules.length, (i) => MapEntry(rules[i], (values[i] as List).cast<String>())));
}

int? inspectedRuleIndex(List<Map<String, dynamic>> rules, int index, String uuid) {
  if (uuid.isNotEmpty) {
    index = rules.indexWhere((rule) => rule['uuid']?.toString().trim() == uuid);
  }
  return index >= 0 && index < rules.length ? index : null;
}

Map<Map<String, dynamic>, Map<String, bool>> ruleRelations(
  List<Map<String, dynamic>> rules,
  List<dynamic> values,
) {
  if (rules.length != values.length) throw StateError('规则查询结果已失效');
  return Map<Map<String, dynamic>, Map<String, bool>>.identity()
    ..addEntries(Iterable.generate(rules.length, (i) => MapEntry(rules[i], (values[i] as Map).cast<String, bool>())));
}

String ruleSetOperator(Map<String, bool>? relations, String raw) => switch (relations?[raw]) {
  true => '或',
  false => '且',
  null => '关联',
};

bool ruleVisible(bool? decision, Iterable<String>? references, Map<String, bool> hits) =>
    decision == true || (references?.any((tag) => hits[tag] == true) ?? false);

({int? winner, Set<int> passed, Set<int> shadowed}) traceRules(
  int count,
  bool Function(int) disabled,
  bool? Function(int) decision,
  bool Function(int) pass,
) {
  int? winner;
  final passed = <int>{};
  final shadowed = <int>{};
  for (var i = 0; i < count; i++) {
    if (disabled(i)) continue;
    final hit = decision(i);
    if (hit == false) continue;
    if (hit == null) {
      if (winner == null && !pass(i)) break;
      continue;
    }
    if (pass(i)) {
      if (winner == null) passed.add(i);
    } else if (winner == null) {
      winner = i;
    } else {
      shadowed.add(i);
    }
  }
  return (winner: winner, passed: passed, shadowed: shadowed);
}
