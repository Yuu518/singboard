import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:singboard_native/glass_ui.dart';

void main() {
  testWidgets('测速进度允许取消，忙碌时保持禁用', (tester) async {
    var taps = 0;
    for (final busy in [false, true]) {
      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(
            body: SpeedtestActionPill(
              progress: (2, 5),
              busy: busy,
              onTap: () => taps++,
            ),
          ),
        ),
      );
      await tester.tap(find.text('2/5'));
      await tester.pump();
      expect(taps, 1);
    }
  });

  testWidgets('底栏拖动松手后切页，取消保留当前页，重复点选会回调当前页', (tester) async {
    const destinations = [
      GlassBottomNavItem('home', '概览'),
      GlassBottomNavItem('proxies', '代理'),
      GlassBottomNavItem('connections', '连接'),
      GlassBottomNavItem('logs', '日志'),
      GlassBottomNavItem('rules', '规则'),
    ];
    var index = 0;
    final changes = <int>[];
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          bottomNavigationBar: StatefulBuilder(
            builder: (_, update) => GlassBottomNav(
              index: index,
              items: destinations,
              onChanged: (next) => update(() {
                index = next;
                changes.add(next);
              }),
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    Offset at(String text) => tester.getCenter(find.text(text).first);
    final first = at('概览'), third = at('连接');
    final cancelled = await tester.startGesture(first);
    await cancelled.moveTo(third);
    await tester.pump(const Duration(milliseconds: 80));
    expect(changes, isEmpty);
    await cancelled.cancel();
    await tester.pumpAndSettle();
    expect(changes, isEmpty);
    final chosen = await tester.startGesture(first);
    await chosen.moveTo(third);
    await tester.pump();
    expect(changes, isEmpty);
    await chosen.up();
    await tester.pumpAndSettle();
    expect(changes, [2]);
    await tester.tapAt(third);
    await tester.pumpAndSettle();
    expect(changes, [2, 2]);
  });

  testWidgets('底栏胶囊跟随外部页面滑动进度并在结束后归位', (tester) async {
    const destinations = [
      GlassBottomNavItem('home', '概览'),
      GlassBottomNavItem('proxies', '代理'),
      GlassBottomNavItem('connections', '连接'),
    ];
    final progress = ValueNotifier<double?>(null);
    addTearDown(progress.dispose);
    await tester.pumpWidget(
      MaterialApp(
        home: Scaffold(
          bottomNavigationBar: GlassBottomNav(
            index: 0,
            items: destinations,
            pageProgress: progress,
            onChanged: (_) {},
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    progress.value = 0.6;
    await tester.pump(const Duration(milliseconds: 60));
    progress.value = 1.0;
    await tester.pump(const Duration(milliseconds: 60));
    progress.value = null;
    await tester.pumpAndSettle();
    expect(find.byType(GlassBottomNav), findsOneWidget);
  });

  testWidgets('API 不可用时拦截操作，恢复后可在同一页面继续', (tester) async {
    var clicks = 0;
    Widget page((String, String, bool)? mask) => MaterialApp(
      home: GlassApiGate(
        mask: mask,
        child: TextButton(onPressed: () => clicks++, child: const Text('断开连接')),
      ),
    );
    await tester.pumpWidget(
      page(('Clash API 密钥不匹配', '请在设置中检查 Clash API 密钥', false)),
    );
    expect(find.text('Clash API 密钥不匹配'), findsOneWidget);
    await tester.tap(find.text('断开连接'), warnIfMissed: false);
    expect(clicks, 0);
    await tester.pumpWidget(page(null));
    await tester.pumpAndSettle();
    await tester.tap(find.text('断开连接'));
    expect(clicks, 1);
  });

  testWidgets('单层顶栏承载次标签切换与设置入口，二级页顶栏支持自定义次标签', (tester) async {
    var showProviders = false;
    var settingsClicks = 0;
    var subTab = 0;
    await tester.pumpWidget(
      MaterialApp(
        home: StatefulBuilder(
          builder: (_, update) => Scaffold(
            body: Column(
              children: [
                GlassAppHeader(
                  leading: GlassSegmented<bool>(
                    compact: true,
                    items: const [(false, '代理组'), (true, '提供商')],
                    counts: const {false: 6, true: 2},
                    value: showProviders,
                    onChanged: (v) => update(() => showProviders = v),
                  ),
                  showStatusPill: true,
                  compactStatusPill: true,
                  connected: true,
                  statusText: '运行中',
                  onSettingsTap: () => settingsClicks++,
                ),
                GlassSubpageHeader(
                  centerTitle: true,
                  scrollProgress: 0.5,
                  titleWidget: GlassSegmented<int>(
                    compact: true,
                    items: const [(0, '设备'), (1, 'Taildrop'), (2, 'SSH')],
                    badges: const {0: '4/6'},
                    value: subTab,
                    onChanged: (v) => update(() => subTab = v),
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.text('提供商'));
    await tester.pumpAndSettle();
    expect(showProviders, isTrue);
    await tester.tap(find.byTooltip('设置'));
    await tester.pumpAndSettle();
    expect(settingsClicks, 1);
    await tester.tap(find.text('Taildrop'));
    await tester.pumpAndSettle();
    expect(subTab, 1);
  });
}
