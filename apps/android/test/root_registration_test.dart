import 'package:flutter_test/flutter_test.dart';
import 'package:singboard_native/native_stream.dart';

void main() {
  test('manual start refreshes the paused boot state after registration', () async {
    final previous = {'nativeRootEnabled': true, 'rootInstallPending': true};
    final current = await registrationPreferences(
      'root_start',
      previous,
      () async => {...previous, 'rootInstallPending': false},
    );
    expect(current['rootInstallPending'], isFalse);
    expect(previous['rootInstallPending'], isTrue);
    expect(await registrationPreferences('root_stop', previous, () => throw StateError('unexpected')), same(previous));
  });

  test('unrelated preference writes keep transfer and SSH targets', () {
    final prefs = {
      'clashApis': [{'id': 'a', 'url': 'http://localhost:9090'}],
      'nativeRootEnabled': true,
      'configPath': '/a.json',
    };
    final original = serviceTarget(prefs);
    expect(serviceTarget({...prefs, 'glassTint': 0.2}), original);
    expect(serviceTarget({...prefs, 'configPath': '/b.json'}), isNot(original));
    expect(serviceTarget({...prefs, 'clashApis': [{'id': 'b'}]}), isNot(original));
  });
}
