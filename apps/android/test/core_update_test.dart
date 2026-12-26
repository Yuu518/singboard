import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:singboard_native/maintenance_page.dart';

void main() {
  testWidgets('取消核心更新不会触发完成回调，再次打开时只显示一个确认框', (tester) async {
    await tester.pumpWidget(const MaterialApp(home: Scaffold()));
    final context = tester.element(find.byType(Scaffold));
    Future<void> open() => showCoreUpdate(
      context,
      dir: 'test',
      summary: 'v1.14.4',
      ticket: 'test',
      values: const {'core': ' /data/adb/singboard/sing-box '},
      onResult: (_) => fail('取消时不应返回更新结果'),
    );

    for (final useBack in [true, false]) {
      final dialog = open();
      await open();
      await tester.pumpAndSettle();
      expect(find.text('发现核心更新'), findsOneWidget);
      expect(find.text('目标：/data/adb/singboard/sing-box'), findsOneWidget);
      if (useBack) {
        await tester.binding.handlePopRoute();
      } else {
        await tester.tap(find.text('稍后'));
      }
      await tester.pumpAndSettle();
      await dialog;
      expect(find.text('核心更新完成'), findsNothing);
      expect(find.text('发现核心更新'), findsNothing);
    }
  });

  test('跳过安装或缺少安装结果时不显示更新完成', () {
    for (final reply in [
      {'text': '本地核心版本高于上游版本（v1.14.4）'},
      {'version': 'v1.14.4'},
      {'restarted': false},
    ]) {
      expect(CoreUpdateOutcome.fromReply(reply).installed, isFalse);
    }
  });

  test('配置不兼容时保留原因且不视为已安装', () {
    final outcome = CoreUpdateOutcome.fromReply({
      'text': '当前配置未通过新核心校验，核心未更新',
      'blocked': 'unknown field',
    });
    expect(outcome.installed, isFalse);
    expect(outcome.blocked, 'unknown field');
  });

  test('停止核心更新后保留修改配置的提示', () {
    final outcome = CoreUpdateOutcome.fromReply({
      'text': '已更新到 v1.15.0',
      'version': 'v1.15.0',
      'restarted': false,
      'warning': '请修改配置后再启动核心',
    });
    expect(outcome.installed, isTrue);
    expect(outcome.blocked, isNull);
    expect(outcome.warning, '请修改配置后再启动核心');
  });

  test('安装成功时保留版本和实际重启状态', () {
    for (final restarted in [false, true]) {
      final outcome = CoreUpdateOutcome.fromReply({
        'text': '已更新到 v1.14.4',
        'version': 'v1.14.4',
        'restarted': restarted,
      });
      expect(outcome.installed, isTrue);
      expect(outcome.version, 'v1.14.4');
      expect(outcome.restarted, restarted);
    }
  });
}
