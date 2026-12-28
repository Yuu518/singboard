import 'package:flutter_test/flutter_test.dart';
import 'package:singboard_native/native_stream.dart';
import 'package:singboard_native/rule_lookup.dart';

void main() {
  test('only loopback APIs depend on the local Root service', () {
    const root = {'nativeRootEnabled': true};
    for (final host in ['localhost', '127.0.0.1', '[::1]']) {
      expect(usesLocalRoot('http://$host:9090', root), isTrue);
    }
    expect(usesLocalRoot('https://remote.example.com', root), isFalse);
    expect(usesLocalRoot('http://127.0.0.1:9090', {}), isFalse);
  });

  test('native query results retain unknown and distinguish identical summaries', () {
    final rules = [
      {'payload': 'domain_regex=[^foo bar]'},
      {'payload': 'domain_regex=[^foo bar]'},
      {'payload': r'domain_regex=\Afoo\.test\z'},
      {'payload': 'ip_cidr=10.2.0.0/16'},
    ];
    final decisions = ruleDecisions(rules, [null, false, true, true]);
    expect(decisions.containsKey(rules[0]), isTrue);
    expect(decisions[rules[0]], isNull);
    expect(decisions[rules[1]], isFalse);
    expect(decisions[rules[2]], isTrue);
    expect(decisions[rules[3]], isTrue);
    expect(() => ruleDecisions(rules, [true]), throwsStateError);
  });

  test('rule labels preserve classes and grouped expressions', () {
    expect(splitRuleValues('[a-z 0-9_]', key: 'domain_regex'), ['[a-z 0-9_]']);
    expect(splitRuleValues(r'[^foo$ ^bar$]', key: 'domain_regex'), [r'^foo$', r'^bar$']);
    expect(splitRuleTerms('!(domain=a.test || domain=b.test) && domain=z.test'), [
      (null, '!(domain=a.test || domain=b.test)'),
      ('且', 'domain=z.test'),
    ]);
  });

  test('provider matches remain visible independently of route decisions', () {
    expect(ruleVisible(null, ruleSetTags('(network=tcp && rule_set=b)'), {'b': true}), isTrue);
    expect(ruleVisible(null, ruleSetTags('rule_set=[a b]'), {'b': false}), isFalse);
    expect(ruleVisible(true, null, {}), isTrue);
  });

  test('unknown non-terminal actions do not block a later route', () {
    for (final pass in [true, false]) {
      final trace = traceRules(2, (i) => false, (i) => i == 0 ? null : true, (i) => i == 0 && pass);
      expect(trace.winner, pass ? 1 : null);
      expect(trace.passed, isEmpty);
    }
  });

  test('provider tags come from conditions, not regex literals', () {
    for (final body in ['domain_regex=^rule_set=b', 'domain_regex=(rule_set=b)', 'domain_regex=[^foo rule_set=b ^bar]']) {
      expect(ruleVisible(null, ruleSetTags(body), {'b': true}), isFalse);
    }
    expect(ruleVisible(null, ruleSetTags('!(network=tcp && (rule_set=[a b] || rule_set=c))'), {'c': true}), isTrue);
  });

  test('a regex that looks like an extra field uses native provider references', () {
    final rules = [{'payload': 'domain_regex=^foo rule_set=b'}, {'payload': 'network=tcp rule_set=b'}];
    final references = ruleReferences(rules, [[], ['b']]);
    expect(ruleVisible(false, references[rules.first], {'b': true}), isFalse);
    expect(ruleVisible(null, references[rules.last], {'b': true}), isTrue);
    expect(() => ruleReferences(rules, []), throwsStateError);
  });

  test('one provider can be a source, destination or ambiguous on different rows', () {
    final rules = List.generate(3, (_) => {'payload': 'domain=a.test rule_set=b'});
    final relations = ruleRelations(rules, [{'b': false}, {'b': true}, {}]);
    expect(ruleSetOperator(relations[rules[0]], 'b'), '且');
    expect(ruleSetOperator(relations[rules[1]], 'b'), '或');
    expect(ruleSetOperator(relations[rules[2]], 'b'), '关联');
    expect(ruleSetOperator(null, 'b'), '关联');
    expect(() => ruleRelations(rules, []), throwsStateError);
  });

  test('open rule details follow the uuid across refresh and expire on removal', () {
    final rules = [{'uuid': 'a'}, {'uuid': 'b'}];
    expect(inspectedRuleIndex(rules, 0, 'b'), 1);
    expect(inspectedRuleIndex(rules, 0, 'missing'), isNull);
    expect(inspectedRuleIndex(rules, 0, ''), 0);
    expect(inspectedRuleIndex([], 0, ''), isNull);
  });
}
