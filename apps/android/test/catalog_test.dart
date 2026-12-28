import 'dart:async';

import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:singboard_native/catalog_page.dart';
import 'package:singboard_native/glass_ui.dart';

void main() {
  test('formatUpdatedRelative handles RFC3339 timestamps and zero times', () {
    final now = DateTime.utc(2026, 11, 23, 3, 0, 0);
    expect(
      formatUpdatedRelative('2026-11-23T02:59:45Z', now: now),
      '15 秒前',
    );
    expect(
      formatUpdatedRelative('2026-11-23T10:54:59.123456789+08:00', now: now),
      '5 分钟前',
    );
    expect(
      formatUpdatedRelative('2026-11-23T01:00:00Z', now: now),
      '2 小时前',
    );
    expect(
      formatUpdatedRelative('2026-11-20T03:00:00Z', now: now),
      '3 天前',
    );
    expect(formatUpdatedRelative('0001-01-01T00:00:00Z', now: now), '');
    expect(formatUpdatedRelative('', now: now), '');
  });

  testWidgets('SpinningPanelIcon rotates while spinning and settles when stopped', (
    tester,
  ) async {
    Future<void> pumpIcon(bool spinning) {
      return tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: Center(
              child: SpinningPanelIcon(
                'refresh',
                size: 16,
                color: Colors.blue,
                spinning: spinning,
              ),
            ),
          ),
        ),
      );
    }

    await pumpIcon(false);
    final transition = () => tester.widget<RotationTransition>(
      find.descendant(
        of: find.byType(SpinningPanelIcon),
        matching: find.byType(RotationTransition),
      ),
    );
    expect(transition().turns.value, 0.0);

    await pumpIcon(true);
    await tester.pump(const Duration(milliseconds: 250));
    expect(transition().turns.value, greaterThan(0.0));

    await pumpIcon(false);
    await tester.pumpAndSettle();
    expect(transition().turns.value, 0.0);
  });

  testWidgets('GlassSegmented renders count badges and slides on selection change', (
    tester,
  ) async {
    var selected = false;
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: StatefulBuilder(
            builder: (context, setState) => Center(
              child: GlassSegmented<bool>(
                items: const [(false, '代理组'), (true, '代理提供商')],
                counts: const {false: 15, true: 5},
                value: selected,
                onChanged: (v) => setState(() => selected = v),
              ),
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    expect(find.text('代理组'), findsOneWidget);
    expect(find.text('15'), findsOneWidget);
    expect(find.text('代理提供商'), findsOneWidget);
    expect(find.text('5'), findsOneWidget);
    final before = tester.widget<AnimatedPositioned>(find.byType(AnimatedPositioned));
    expect(before.left, 0.0);

    await tester.tap(find.text('代理提供商'));
    await tester.pumpAndSettle();
    expect(selected, isTrue);
    final after = tester.widget<AnimatedPositioned>(find.byType(AnimatedPositioned));
    expect(after.left, greaterThan(0.0));
  });

  test('reconcileLoadedDelays preserves failed delays across reloads until new success', () {
    final delays = <String, int?>{
      'Dead': 0,
      'Stale': 0,
      'Recovered': 0,
      'Testing': null,
      'Auto': 0,
      'Global': 0,
    };
    final baselines = <String, int?>{
      'Dead': null,
      'Stale': 85,
      'Recovered': 85,
      'Testing': 40,
      'Auto': null,
      'Global': null,
    };
    final groups = <Item>[
      {
        'name': 'Global',
        'now': 'Auto',
        'nodes': <Item>[
          {'name': 'Auto'},
          {'name': 'Dead'},
          {'name': 'Stale', 'delay': 85},
          {'name': 'Recovered', 'delay': 64},
          {'name': 'Testing', 'delay': 40},
        ],
      },
      {
        'name': 'Auto',
        'now': 'SG-1',
        'nodes': <Item>[
          {'name': 'SG-1', 'delay': 45},
        ],
      },
    ];

    reconcileLoadedDelays(
      delays: delays,
      failedBaselines: baselines,
      groups: groups,
      providers: const [],
      isTesting: (name) => name == 'Testing',
    );

    expect(delays['Dead'], 0);
    expect(delays['Stale'], 0);
    expect(delays.containsKey('Recovered'), isFalse);
    expect(delays.containsKey('Testing'), isTrue);
    expect(delays['Testing'], isNull);
    expect(delays.containsKey('Auto'), isFalse);
    expect(delays.containsKey('Global'), isFalse);
  });

  test('changedGroupSelections detects switched auto groups only', () {
    final prev = <Item>[
      {'name': 'Auto', 'now': 'HK-1'},
      {'name': 'Fallback', 'now': 'JP-1'},
      {'name': 'Proxy', 'now': 'Auto'},
    ];
    final next = <Item>[
      {'name': 'Auto', 'now': 'SG-1'},
      {'name': 'Fallback', 'now': 'JP-1'},
      {'name': 'Proxy', 'now': 'Auto'},
      {'name': 'NewGroup', 'now': 'US-1'},
    ];
    expect(changedGroupSelections(prev, next), [('Auto', 'SG-1')]);
  });

  test('catalogItemsEqual compares nested proxy group payloads structurally', () {
    final a = <Item>[
      {
        'name': 'Auto',
        'kind': 'URLTest',
        'now': 'HK-1',
        'nodes': [
          {'name': 'HK-1', 'delay': 40},
          {'name': 'SG-1', 'delay': 55},
        ],
      },
    ];
    final same = <Item>[
      {
        'name': 'Auto',
        'kind': 'URLTest',
        'now': 'HK-1',
        'nodes': [
          {'name': 'HK-1', 'delay': 40},
          {'name': 'SG-1', 'delay': 55},
        ],
      },
    ];
    final switched = <Item>[
      {
        'name': 'Auto',
        'kind': 'URLTest',
        'now': 'SG-1',
        'nodes': [
          {'name': 'HK-1', 'delay': 40},
          {'name': 'SG-1', 'delay': 55},
        ],
      },
    ];
    expect(catalogItemsEqual(a, same), isTrue);
    expect(catalogItemsEqual(a, switched), isFalse);
  });

  test('runProviderUpdatePool runs sliding concurrency and reports fastest first', () async {
    final names = [for (var i = 0; i < 8; i++) 'p$i'];
    final completers = {for (final n in names) n: Completer<void>()};
    final started = <String>[];
    final finished = <String>[];
    final errors = <String, Object?>{};
    var active = 0;
    var peak = 0;

    final poolFuture = runProviderUpdatePool(
      names,
      concurrency: 6,
      task: (name) async {
        started.add(name);
        active++;
        if (active > peak) peak = active;
        try {
          await completers[name]!.future;
        } finally {
          active--;
        }
      },
      onItemDone: (name, err) {
        finished.add(name);
        errors[name] = err;
      },
      isCancelled: () => false,
    );

    await Future<void>.delayed(Duration.zero);
    expect(started, ['p0', 'p1', 'p2', 'p3', 'p4', 'p5']);
    expect(peak, 6);

    completers['p3']!.complete();
    await Future<void>.delayed(Duration.zero);
    expect(finished, ['p3']);
    expect(started, ['p0', 'p1', 'p2', 'p3', 'p4', 'p5', 'p6']);

    completers['p1']!.completeError('boom');
    await Future<void>.delayed(Duration.zero);
    expect(finished, ['p3', 'p1']);
    expect(errors['p1'], 'boom');
    expect(started.length, 8);

    for (final n in ['p0', 'p2', 'p4', 'p5', 'p6', 'p7']) {
      completers[n]!.complete();
    }
    await poolFuture;
    expect(finished.length, 8);
    expect(peak, 6);
  });

  testWidgets('GlassBackdropActionPill renders tooltip, semantics, and tap state', (
    tester,
  ) async {
    var tapped = 0;
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          body: Center(
            child: GlassBackdropActionPill(
              icon: const SizedBox(width: 13, height: 13),
              label: '全部更新',
              tooltip: '更新全部规则提供商',
              onTap: () => tapped++,
            ),
          ),
        ),
      ),
    );
    expect(find.text('全部更新'), findsOneWidget);
    expect(find.byType(Tooltip), findsOneWidget);
    await tester.tap(find.text('全部更新'));
    await tester.pumpAndSettle();
    expect(tapped, 1);
  });

  test('a full rule refresh supersedes old polls and queues one later poll', () {
    final reads = CatalogReads();
    final old = reads.beginPoll()!;
    final refresh = reads.beginLoad();
    expect(reads.current(old), isFalse);
    expect(reads.finish(old), isFalse);
    expect(reads.beginPoll(), isNull);
    expect(reads.beginPoll(), isNull);
    expect(reads.finish(refresh), isTrue);
    final next = reads.beginPoll()!;
    expect(reads.current(next), isTrue);
    expect(reads.finish(next), isFalse);
    final first = reads.beginLoad();
    final second = reads.beginLoad();
    expect(reads.finish(first), isFalse);
    expect(reads.beginPoll(), isNull);
    expect(reads.finish(second), isTrue);
    reads.reset();
    expect(reads.current(second), isFalse);
    expect(reads.beginPoll(), isNotNull);
  });
}
