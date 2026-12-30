import 'dart:io';
import 'dart:typed_data';
import 'dart:ui' as ui;

import 'package:flutter/rendering.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:singboard_native/glass_ui.dart';

Future<ui.Image> _buildVerticalBandImage(int width, int height) async {
  final recorder = ui.PictureRecorder();
  final canvas = ui.Canvas(
    recorder,
    Rect.fromLTWH(0, 0, width.toDouble(), height.toDouble()),
  );
  canvas.drawRect(
    Rect.fromLTWH(0, 0, width.toDouble(), height * 0.5),
    Paint()..color = const Color(0xFFFF0000),
  );
  canvas.drawRect(
    Rect.fromLTWH(0, height * 0.5, width.toDouble(), height * 0.5 - 4),
    Paint()..color = const Color(0xFF00FF00),
  );
  canvas.drawRect(
    Rect.fromLTWH(0, height - 4.0, width.toDouble(), 4),
    Paint()..color = const Color(0xFF0000FF),
  );
  final picture = recorder.endRecording();
  final image = await picture.toImage(width, height);
  picture.dispose();
  return image;
}

Future<Color> _samplePixel(
  WidgetTester tester,
  GlobalKey boundaryKey,
  Offset position,
) async {
  final pixelAt = await _capturePixels(tester, boundaryKey);
  return pixelAt(position);
}

Future<Color Function(Offset)> _capturePixels(
  WidgetTester tester,
  GlobalKey boundaryKey, {
  double pixelRatio = 1,
}) async {
  final boundary =
      boundaryKey.currentContext!.findRenderObject()! as RenderRepaintBoundary;
  final data = await tester.runAsync<ByteData?>(() async {
    final image = await boundary.toImage(pixelRatio: pixelRatio);
    try {
      return await image.toByteData(format: ui.ImageByteFormat.rawRgba);
    } finally {
      image.dispose();
    }
  });
  final bytes = data!;
  final width = (boundary.size.width * pixelRatio).round();
  final height = (boundary.size.height * pixelRatio).round();
  return (position) {
    final x = position.dx.round().clamp(0, width - 1);
    final y = position.dy.round().clamp(0, height - 1);
    final offset = (y * width + x) * 4;
    return Color.fromARGB(
      bytes.getUint8(offset + 3),
      bytes.getUint8(offset),
      bytes.getUint8(offset + 1),
      bytes.getUint8(offset + 2),
    );
  };
}

Offset _afterFirstGlyph(WidgetTester tester, String text) {
  final paragraph = tester.renderObject<RenderParagraph>(find.text(text));
  final glyph = paragraph.getBoxesForSelection(const TextSelection(baseOffset: 0, extentOffset: 1)).first;
  return paragraph.localToGlobal(glyph.toRect().centerRight) + const Offset(1, 0);
}

void main() {
  testWidgets('Scrolling updates toolbar ink but leaves bottom navigation on the wallpaper', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(400, 680);
    addTearDown(tester.view.reset);
    final scroll = ScrollController();
    addTearDown(scroll.dispose);
    await tester.pumpWidget(
      MaterialApp(
        home: GlassEnvironment(
          tint: 0,
          wallpaperPath: null,
          wallpaperRevision: 0,
          child: GlassBackdrop(
            child: Stack(
              children: [
                Positioned.fill(
                  child: GlassScrollContent(
                    child: ListView(
                      controller: scroll,
                      itemExtent: 340,
                      children: const [
                        Row(
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          children: [
                            Expanded(child: ColoredBox(color: Colors.black)),
                            SizedBox(width: 72, child: ColoredBox(color: Colors.white)),
                          ],
                        ),
                        Row(
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          children: [
                            Expanded(child: ColoredBox(color: Colors.white)),
                            SizedBox(width: 72, child: ColoredBox(color: Colors.black)),
                          ],
                        ),
                        ColoredBox(color: Colors.black),
                      ],
                    ),
                  ),
                ),
                Positioned(
                  top: 12,
                  left: 20,
                  child: GlassSegmented<int>(
                    floating: true,
                    items: const [(0, 'Selected'), (1, 'Other')],
                    value: 0,
                    onChanged: (_) {},
                  ),
                ),
                Positioned(
                  top: 12,
                  right: 12,
                  child: GlassHeaderPill(
                    width: 34,
                    child: Builder(
                      builder: (context) => PanelIcon(
                        'settings',
                        size: 17,
                        color: SingboardColors.of(context).ink,
                      ),
                    ),
                  ),
                ),
                Center(
                  child: GlassSegmented<int>(
                    items: const [(0, 'Card')],
                    value: 0,
                    onChanged: (_) {},
                  ),
                ),
                Positioned(
                  bottom: 0,
                  left: 0,
                  right: 0,
                  child: GlassBottomNav(
                    index: 0,
                    items: const [
                      GlassBottomNavItem('home', 'Home'),
                      GlassBottomNavItem('logs', 'Logs'),
                    ],
                    onChanged: (_) {},
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
    Color ink(String label) => tester.widget<Text>(find.text(label).first).style!.color!;
    double settingsInk() => tester.widget<PanelIcon>(
      find.byWidgetPredicate((widget) => widget is PanelIcon && widget.name == 'settings'),
    ).color.computeLuminance();

    Future<void> settle(bool light) async {
      for (var i = 0; i < 24 && (ink('Other').computeLuminance() > .8) != light; i++) {
        await tester.pump(const Duration(milliseconds: 70));
        final luminance = ink('Other').computeLuminance();
        expect(luminance, anyOf(lessThan(.05), greaterThan(.80)));
        await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 30)));
      }
      await tester.pump(const Duration(milliseconds: 70));
      expect(ink('Other').computeLuminance(), anyOf(lessThan(.05), greaterThan(.80)));
      await tester.pumpAndSettle();
    }

    void expectLightControl() {
      final context = tester.element(find.text('Other').first);
      expect(SingboardColors.of(context).dark, isFalse);
      expect(SingboardColors.of(context).floatingGlassRgb, Colors.white);
      expect(GlassScope.of(context).darkMix, 0);
    }

    await settle(true);
    expectLightControl();
    expect(ink('Selected').computeLuminance(), lessThan(.05));
    expect(settingsInk(), greaterThan(.80));
    final card = ink('Card');
    expect(ink('Other').computeLuminance(), greaterThan(.80));
    final home = find.text('Home').last;
    final logs = find.text('Logs').first;
    final homeIcon = find.byWidgetPredicate((w) => w is PanelIcon && w.name == 'home').last;
    final logsIcon = find.byWidgetPredicate((w) => w is PanelIcon && w.name == 'logs').first;
    final sample = GlassScope.of(tester.element(logs)).navBackdropRgb;
    final selected = tester.widget<Text>(home).style!.color!;
    final inactive = ink('Logs');
    expect(sample, isNotNull);
    expect(inactive.computeLuminance(), lessThan(.05));
    void expectStableBar() {
      expect(GlassScope.of(tester.element(logs)).navBackdropRgb, sample);
      expect(tester.widget<Text>(home).style!.color, selected);
      expect(tester.widget<PanelIcon>(homeIcon).color, selected);
      expect(ink('Logs'), inactive);
      expect(tester.widget<PanelIcon>(logsIcon).color, inactive);
    }

    for (var offset = 20; offset <= 340; offset += 20) {
      scroll.jumpTo(offset.toDouble());
      await tester.pump(const Duration(milliseconds: 32));
      await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 10)));
      await tester.pump();
      expectStableBar();
    }
    await settle(false);
    expectLightControl();
    expect(ink('Other').computeLuminance(), lessThan(.05));
    expectStableBar();
    expect(settingsInk(), lessThan(.05));
    expect(ink('Card'), card);
    expect(tester.takeException(), isNull);
  });

  testWidgets('Glass sliders follow the track, expand and settle after release', (
    tester,
  ) async {
    final tint = ValueNotifier(0.25);
    final font = ValueNotifier(1.0);
    addTearDown(tint.dispose);
    addTearDown(font.dispose);
    double? savedTint, savedFont;
    await tester.pumpWidget(
      MaterialApp(
        home: Material(
          child: Column(
            children: [
              ValueListenableBuilder<double>(
                valueListenable: tint,
                builder: (_, value, _) => GlassTintSliderWidget(
                  value: value,
                  onChanged: (v) => tint.value = v,
                  onChangeEnd: (v) => savedTint = v,
                ),
              ),
              ValueListenableBuilder<double>(
                valueListenable: font,
                builder: (_, value, _) => GlassFontScaleSliderWidget(
                  value: value,
                  onChanged: (v) => font.value = v,
                  onChangeEnd: (v) => savedFont = v,
                ),
              ),
            ],
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    for (final type in [GlassTintSliderWidget, GlassFontScaleSliderWidget]) {
      final track = find.descendant(
        of: find.byType(type),
        matching: find.byType(Slider),
      );
      final thumb = find.descendant(
        of: find.byType(type),
        matching: find.byType(ClipRRect),
      );
      final bounds = tester.getRect(track);
      final initial = type == GlassTintSliderWidget ? .1339746 : .2;
      expect(
        tester.getCenter(thumb).dx,
        closeTo(bounds.left + 20 + (bounds.width - 40) * initial, .01),
      );
      expect(tester.getSize(thumb), const Size(40, 26));
      final drag = await tester.startGesture(tester.getCenter(thumb));
      await drag.moveBy(const Offset(50, 0));
      await tester.pumpAndSettle();
      expect(tester.getSize(thumb).width, greaterThan(40));
      await drag.moveTo(tester.getCenter(track));
      await tester.pumpAndSettle();
      expect(tester.getCenter(thumb).dx, closeTo(tester.getCenter(track).dx, 1));
      await drag.up();
      await tester.pumpAndSettle();
      expect(tester.getSize(thumb), const Size(40, 26));
    }
    expect(tint.value, .75);
    expect(savedTint, .75);
    expect(savedFont, closeTo(1.15, .001));
  });

  testWidgets('Glass tint eases after snapping and restores the same slider position', (tester) async {
    double? preview, saved;
    await tester.pumpWidget(
      MaterialApp(
        home: Material(
          child: GlassTintSliderWidget(
            value: .75,
            onChanged: (v) => preview = v,
            onChangeEnd: (v) => saved = v,
          ),
        ),
      ),
    );
    final slider = tester.widget<Slider>(find.byType(Slider));
    expect(slider.value, .5);
    for (var i = 0; i <= 200; i++) {
      final pos = i / 200;
      final snapped = (pos - .5).abs() <= .012 ? .5 : pos;
      slider.onChanged!(pos);
      slider.onChangeEnd!(pos);
      expect(preview, closeTo(1 - (1 - snapped) * (1 - snapped), 1e-8));
      expect(saved, preview);
      expect(GlassTintSliderWidget.positionForTint(saved!), closeTo(snapped, 1e-8));
    }
  });

  testWidgets('Glass tint fills the entire track only at the maximum', (tester) async {
    final key = GlobalKey();
    final tint = ValueNotifier(.75);
    addTearDown(tint.dispose);
    double? saved;
    await tester.pumpWidget(
      MaterialApp(
        home: RepaintBoundary(
          key: key,
          child: Material(
            color: Colors.white,
            child: Center(
              child: ValueListenableBuilder<double>(
                valueListenable: tint,
                builder: (_, value, _) => GlassTintSliderWidget(
                  value: value,
                  onChanged: (v) => tint.value = v,
                  onChangeEnd: (v) => saved = v,
                ),
              ),
            ),
          ),
        ),
      ),
    );
    final track = tester.getRect(find.byType(Slider));
    final left = track.centerLeft + const Offset(8, 0);
    final right = track.centerRight - const Offset(8, 0);
    final middle = await _capturePixels(tester, key);
    expect(middle(left).b - middle(left).r, greaterThan(.3));
    expect(middle(right).b - middle(right).r, lessThan(.1));
    for (final pos in [left, right, left]) {
      final drag = await tester.startGesture(pos);
      await tester.pumpAndSettle();
      final expected = pos == left ? 0.0 : 1.0;
      expect(tint.value, expected);
      final pixel = await _capturePixels(tester, key);
      for (final point in [left, track.center, right]) {
        final color = pixel(point);
        expect(color.b - color.r, expected == 0 ? lessThan(.1) : greaterThan(.3));
      }
      await drag.up();
      await tester.pumpAndSettle();
      expect(saved, expected);
    }
  });

  testWidgets('开关按住时滑块放大，松手后滑到另一侧并复原', (tester) async {
    final value = ValueNotifier(false);
    addTearDown(value.dispose);
    await tester.pumpWidget(
      MaterialApp(
        home: Material(
          child: Center(
            child: ValueListenableBuilder<bool>(
              valueListenable: value,
              builder: (_, on, _) => GlassToggle(
                value: on,
                onChanged: (v) => value.value = v,
              ),
            ),
          ),
        ),
      ),
    );
    final thumb = find.descendant(
      of: find.byType(GlassToggle),
      matching: find.byType(ClipRRect),
    );
    final center = tester.getCenter(find.byType(GlassToggle));
    expect(tester.getSize(thumb), const Size(18, 18));
    expect(tester.getCenter(thumb).dx, closeTo(center.dx - 9, .01));
    final press = await tester.startGesture(center);
    await tester.pumpAndSettle();
    expect(tester.getSize(thumb), const Size(28, 24));
    expect(value.value, isFalse);
    await press.up();
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 16));
    await tester.pump(const Duration(milliseconds: 50));
    expect(tester.getCenter(thumb).dx, inExclusiveRange(center.dx - 9, center.dx + 9));
    await tester.pumpAndSettle();
    expect(value.value, isTrue);
    expect(tester.getSize(thumb), const Size(18, 18));
    expect(tester.getCenter(thumb).dx, closeTo(center.dx + 9, .01));
  });

  testWidgets('设置行的开关可点高度达到 44，禁用时不响应', (tester) async {
    var taps = 0;
    Future<void> pump(bool enabled) => tester.pumpWidget(
      MaterialApp(
        home: Material(
          child: Center(
            child: SizedBox(
              width: 340,
              child: SettingsRow(
                title: '开机自启动',
                subtitle: '开机完成后启动核心。',
                inline: true,
                trailing: GlassToggle(
                  value: false,
                  onChanged: enabled ? (_) => taps++ : null,
                ),
              ),
            ),
          ),
        ),
      ),
    );
    await pump(true);
    final center = tester.getCenter(find.byType(GlassToggle));
    await tester.tapAt(center + const Offset(0, 21));
    await tester.tapAt(center - const Offset(0, 21));
    await tester.tapAt(center - const Offset(27, 0));
    expect(taps, 3);
    await tester.tapAt(center - const Offset(40, 0));
    expect(taps, 3);
    await pump(false);
    await tester.tapAt(center);
    await tester.pumpAndSettle();
    expect(taps, 3);
  });

  testWidgets('相邻圆点之间的空隙归最近的圆点', (tester) async {
    final taps = <int>[];
    await tester.pumpWidget(
      Directionality(
        textDirection: TextDirection.ltr,
        child: Align(
          alignment: Alignment.topLeft,
          child: Wrap(
            spacing: 6,
            children: [
              for (var i = 0; i < 3; i++)
                GlassTapArea(
                  slop: const EdgeInsets.all(3),
                  child: GestureDetector(
                    behavior: HitTestBehavior.opaque,
                    onTap: () => taps.add(i),
                    child: const SizedBox(width: 14, height: 14),
                  ),
                ),
            ],
          ),
        ),
      ),
    );
    for (final x in [7.0, 16.0, 18.0, 27.0, 35.0, 39.0]) {
      await tester.tapAt(Offset(x, 7));
    }
    expect(taps, [0, 0, 1, 1, 1, 2]);
  });

  test('Selected navigation labels keep small text contrast across backdrops', () {
    for (final dark in [false, true]) {
      for (final high in [false, true]) {
        for (final color in [Colors.white, Colors.black, const Color(0xff808080), const Color(0xff98bbe7)]) {
          final scope = GlassScope(
            tint: .25,
            darkMix: dark ? 1 : 0,
            wallpaperPath: 'wallpaper',
            wallpaperRevision: 0,
            navBackdropRgb: color,
            highContrast: high,
            child: const SizedBox.shrink(),
          );
          final colors = SingboardColors(dark, wallpaper: true, highContrast: high);
          final bar = colors.floatingGlassRgb.withValues(alpha: scope.floatingAlpha(dark));
          final selected = scope.bottomNavSelectionStyle(colors, barSurface: bar);
          final opposite = GlassScope(
            tint: scope.tint,
            darkMix: scope.darkMix,
            wallpaperPath: 'wallpaper',
            wallpaperRevision: 1,
            navBackdropRgb: color == Colors.black ? Colors.white : Colors.black,
            adaptiveInkLight: !dark,
            highContrast: high,
            child: const SizedBox.shrink(),
          );
          final inverted = SingboardColors(dark, wallpaper: true, adaptiveInkLight: !dark);
          expect(opposite.bottomNavSelectionStyle(inverted, barSurface: bar).bg, selected.bg);
          expect(opposite.navSelectionStyle(inverted, barAlpha: bar.a).bg, scope.navSelectionStyle(colors, barAlpha: bar.a).bg);
          expect(opposite.adaptiveSelectionChip(inverted).bg, scope.adaptiveSelectionChip(colors).bg);
          final surface = Color.alphaBlend(bar, color);
          final bg = Color.alphaBlend(selected.bg, surface);
          if (dark) {
            final segment = scope.navSelectionStyle(colors, barAlpha: bar.a);
            expect(Color.alphaBlend(segment.bg, surface).computeLuminance(), lessThan(surface.computeLuminance()));
          }
          final a = bg.computeLuminance() + .05;
          final b = selected.ink.computeLuminance() + .05;
          expect(a > b ? a / b : b / a, greaterThanOrEqualTo(high ? 7.0 : 4.5));
        }
      }
    }
  });

  for (final dark in [false, true]) {
    testWidgets('Navigation fill stays visible at rest (dark: $dark)', (
      tester,
    ) async {
      final index = ValueNotifier(1);
      addTearDown(index.dispose);
      final boundary = GlobalKey();
      await tester.pumpWidget(
        MaterialApp(
          theme: dark ? ThemeData.dark() : ThemeData.light(),
          home: Center(
            child: SizedBox(
              width: 408,
              child: RepaintBoundary(
                key: boundary,
                child: ColoredBox(
                  color: dark ? Colors.black : Colors.white,
                  child: GlassScope(
                    tint: 0,
                    darkMix: dark ? 1 : 0,
                    wallpaperPath: null,
                    wallpaperRevision: 0,
                    child: ValueListenableBuilder<int>(
                      valueListenable: index,
                      builder: (_, value, _) => GlassBottomNav(
                        index: value,
                        items: const [
                          GlassBottomNavItem('home', 'Home'),
                          GlassBottomNavItem('proxies', 'Proxies'),
                          GlassBottomNavItem('connections', 'Connections'),
                          GlassBottomNavItem('logs', 'Logs'),
                          GlassBottomNavItem('rules', 'Rules'),
                        ],
                        onChanged: (next) => index.value = next,
                      ),
                    ),
                  ),
                ),
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      final origin = tester.getTopLeft(find.byKey(boundary));
      final pill = find.byWidgetPredicate(
        (w) => w is ClipRRect && w.borderRadius == BorderRadius.circular(99),
      );
      final before = tester.getRect(pill);
      final next = before.center.translate(before.width, 0);
      Future<double> sample(Offset center) async {
        final pt = center.translate(24, -7) - origin;
        return (await _samplePixel(tester, boundary, pt)).g;
      }

      final selected = await sample(before.center);
      final unselected = await sample(next);
      if (dark) {
        expect(unselected * 255, closeTo(32, 4));
        expect(selected * 255, closeTo(15, 4));
      }
      await tester.tapAt(next);
      await tester.pumpAndSettle();
      expect(index.value, 2);
      expect(tester.getCenter(pill).dx, closeTo(next.dx, .01));
      expect(await sample(before.center) - selected, greaterThan(.04));
      expect(unselected - await sample(next), greaterThan(.04));

      final drag = await tester.startGesture(next);
      await tester.pumpAndSettle();
      await drag.moveBy(Offset(-before.width, 0));
      await tester.pumpAndSettle();
      await drag.up();
      await tester.pumpAndSettle();
      expect(index.value, 1);
      expect(await sample(before.center), closeTo(selected, .01));
      expect(await sample(next), closeTo(unselected, .01));
    });
  }

  testWidgets('Pressed navigation preserves label contrast on a warm wallpaper', (tester) async {
    final boundary = GlobalKey();
    const backdrop = Color(0xffb37f61);
    await tester.pumpWidget(
      MaterialApp(
        home: Center(
          child: RepaintBoundary(
            key: boundary,
            child: ColoredBox(
              color: backdrop,
              child: GlassScope(
                tint: .25,
                wallpaperPath: 'wallpaper',
                wallpaperRevision: 0,
                navBackdropRgb: backdrop,
                adaptiveInkLight: true,
                adaptiveInkColor: Colors.white,
                child: GlassBottomNav(
                  index: 1,
                  items: const [
                    GlassBottomNavItem('home', 'Home'),
                    GlassBottomNavItem('proxies', 'Proxies'),
                    GlassBottomNavItem('logs', 'Logs'),
                  ],
                  onChanged: (_) {},
                ),
              ),
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    final pill = find.byWidgetPredicate(
      (w) => w is ClipRRect && w.borderRadius == BorderRadius.circular(99),
    );
    final center = tester.getCenter(pill);
    final touch = await tester.startGesture(center);
    await tester.pumpAndSettle();
    final pt = center.translate(25, -6) - tester.getTopLeft(find.byKey(boundary));
    final bg = await _samplePixel(tester, boundary, pt);
    final ink = tester.widgetList<Text>(find.text('Proxies')).last.style!.color!;
    await touch.up();
    await tester.pumpAndSettle();
    final a = ink.computeLuminance() + .05;
    final b = bg.computeLuminance() + .05;
    expect(a > b ? a / b : b / a, greaterThanOrEqualTo(4.5));
  });

  testWidgets('Reduced motion keeps the navigation bar still while dragging', (tester) async {
    int? selected;
    await tester.pumpWidget(
      MaterialApp(
        home: MediaQuery(
          data: const MediaQueryData(size: Size(800, 600), disableAnimations: true),
          child: Center(
            child: GlassBottomNav(
              index: 0,
              items: const [
                GlassBottomNavItem('home', 'Home'),
                GlassBottomNavItem('logs', 'Logs'),
              ],
              onChanged: (index) => selected = index,
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    final pill = find.byWidgetPredicate(
      (w) => w is ClipRRect && w.borderRadius == BorderRadius.circular(99),
    );
    final rest = tester.getRect(pill);
    final drag = await tester.startGesture(rest.center);
    await tester.pumpAndSettle();
    expect(tester.getRect(pill), rest);
    await drag.moveBy(Offset(rest.width, 0));
    await tester.pumpAndSettle();
    expect(tester.getRect(pill).size, rest.size);
    await drag.up();
    await tester.pumpAndSettle();
    expect(selected, 1);
  });

  testWidgets('Navigation lens stretches symmetrically in both directions', (
    tester,
  ) async {
    Future<Size> dragLens(double direction) async {
      await tester.pumpWidget(
        MaterialApp(
          home: Center(
            child: GlassBottomNav(
              key: ValueKey(direction),
              index: 2,
              items: const [
                GlassBottomNavItem('home', 'Home'),
                GlassBottomNavItem('proxies', 'Proxies'),
                GlassBottomNavItem('connections', 'Connections'),
                GlassBottomNavItem('logs', 'Logs'),
                GlassBottomNavItem('rules', 'Rules'),
              ],
              onChanged: (_) {},
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      final pill = find.byWidgetPredicate(
        (w) => w is ClipRRect && w.borderRadius == BorderRadius.circular(99),
      );
      final rest = tester.getSize(pill);
      final drag = await tester.startGesture(tester.getCenter(pill));
      await tester.pumpAndSettle();
      final held = tester.getSize(pill);
      await drag.moveBy(Offset(120 * direction, 0));
      await tester.pump();
      for (var i = 0; i < 5; i++) {
        await tester.pump(const Duration(milliseconds: 16));
      }
      final moving = tester.getSize(pill);
      expect(moving.width, greaterThan(held.width));
      expect(moving.height, lessThan(held.height));
      await drag.cancel();
      await tester.pumpAndSettle();
      expect(tester.getSize(pill), rest);
      return moving;
    }

    final left = await dragLens(-1);
    final right = await dragLens(1);
    expect(left.width, closeTo(right.width, .01));
    expect(left.height, closeTo(right.height, .01));
  });

  for (final dark in [false, true]) {
    testWidgets('A narrow stripe keeps local label contrast (dark: $dark)', (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(400, 180);
      addTearDown(tester.view.reset);
      final recorder = ui.PictureRecorder();
      final canvas = ui.Canvas(recorder);
      canvas.drawColor(dark ? const Color(0xff121212) : const Color(0xffeeeeee), BlendMode.src);
      canvas.drawRect(
        const Rect.fromLTWH(188, 0, 24, 180),
        Paint()..color = dark ? Colors.white : Colors.black,
      );
      final picture = recorder.endRecording();
      final image = (await tester.runAsync(() => picture.toImage(400, 180)))!;
      picture.dispose();
      addTearDown(image.dispose);
      final key = GlobalKey();
      final colors = SingboardColors(
        dark,
        wallpaper: true,
        adaptiveInkLight: dark,
        adaptiveInkColor: dark ? const Color(0xfff3f5fa) : const Color(0xff1b1b1b),
      );
      await tester.pumpWidget(
        MaterialApp(
          theme: dark ? ThemeData.dark() : ThemeData.light(),
          home: RepaintBoundary(
            key: key,
            child: GlassScope(
              tint: .25,
              darkMix: dark ? 1 : 0,
              wallpaperPath: 'stripe',
              wallpaperRevision: 1,
              adaptiveInkColor: colors.ink,
              adaptiveInkLight: dark,
              blurredWallpaper: image,
              lightTonedWallpaper: image,
              darkTonedWallpaper: image,
              child: GlassCard(
                child: Center(child: Text('A B', style: TextStyle(fontSize: 14, color: colors.muted))),
              ),
            ),
          ),
        ),
      );
      await tester.runAsync(() => ui.FragmentProgram.fromAsset('assets/glass_wallpaper.frag'));
      await tester.pumpAndSettle();
      final edge = await _samplePixel(tester, key, _afterFirstGlyph(tester, 'A B'));
      final glass = await _samplePixel(tester, key, const Offset(200, 63));
      expect((edge.g - glass.g).abs(), lessThan(.03));
      final a = edge.computeLuminance() + .05;
      final b = Color.alphaBlend(colors.muted, edge).computeLuminance() + .05;
      expect(dark ? b / a : a / b, greaterThanOrEqualTo(4.5));
      final outside = await _samplePixel(tester, key, const Offset(280, 90));
      expect(outside.r, dark ? inInclusiveRange(.04, .12) : inInclusiveRange(.90, .98));
    });
  }

  for (final whiteInk in [false, true]) {
    testWidgets('Clear glass keeps wallpaper detail away from ${whiteInk ? 'white' : 'black'} text', (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(480, 160);
      addTearDown(tester.view.reset);
      final recorder = ui.PictureRecorder();
      const light = Color(0xffe6e6e6);
      const dark = Color(0xff202020);
      final color = whiteInk ? dark : light;
      final canvas = ui.Canvas(recorder);
      canvas.drawColor(color, BlendMode.src);
      canvas.drawRect(
        const Rect.fromLTWH(0, 0, 150, 160),
        Paint()..color = whiteInk ? const Color(0xff9e9e9e) : const Color(0xff999999),
      );
      final picture = recorder.endRecording();
      final image = (await tester.runAsync(() => picture.toImage(480, 160)))!;
      picture.dispose();
      addTearDown(image.dispose);
      final key = GlobalKey();
      final ink = whiteInk ? Colors.white : Colors.black;
      final samples = <double>[];
      for (final tint in [0.0, .125, .25]) {
        await tester.pumpWidget(
          MaterialApp(
            theme: whiteInk ? ThemeData.dark() : ThemeData.light(),
            home: RepaintBoundary(
              key: key,
              child: GlassScope(
                tint: tint,
                darkMix: whiteInk ? 1 : 0,
                wallpaperPath: 'mixed',
                wallpaperRevision: 1,
                adaptiveInkColor: ink,
                adaptiveInkLight: whiteInk,
                darkTonedWallpaper: image,
                blurredWallpaper: image,
                lightTonedWallpaper: image,
                child: GlassCard(
                  child: Align(
                    alignment: Alignment.centerLeft,
                    child: Text('A   B', style: TextStyle(fontSize: 16, color: ink)),
                  ),
                ),
              ),
            ),
          ),
        );
        await tester.runAsync(() => ui.FragmentProgram.fromAsset('assets/glass_wallpaper.frag'));
        await tester.pumpAndSettle();
        final behind = await _samplePixel(tester, key, _afterFirstGlyph(tester, 'A   B'));
        final clear = await _samplePixel(tester, key, const Offset(385, 80));
        final glass = await _samplePixel(tester, key, const Offset(110, 80));
        expect((behind.g - glass.g).abs(), lessThan(.03));
        final y = behind.computeLuminance() + .05;
        expect(whiteInk ? 1.05 / y : y / .05, greaterThanOrEqualTo(4.5));
        samples.add((clear.g - color.g).abs());
      }
      expect(samples.first, lessThan(.065));
      expect(samples[1], greaterThan(samples.first));
      expect(samples[1], lessThan(samples.last));
    });
  }

  testWidgets('Changing ink cannot retint the same wallpaper under glass', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(320, 120);
    addTearDown(tester.view.reset);
    final recorder = ui.PictureRecorder();
    final canvas = ui.Canvas(recorder);
    canvas.drawColor(const Color(0xff1c3240), BlendMode.src);
    canvas.drawRect(const Rect.fromLTWH(160, 0, 160, 120), Paint()..color = const Color(0xffefd51e));
    final picture = recorder.endRecording();
    final image = (await tester.runAsync(() => picture.toImage(320, 120)))!;
    picture.dispose();
    addTearDown(image.dispose);
    final key = GlobalKey();
    await tester.runAsync(() => ui.FragmentProgram.fromAsset('assets/glass_wallpaper.frag'));
    for (final dark in [false, true]) {
      late double clearRange;
      for (final tint in [0.0, .125, .25, .5, .75, 1.0]) {
        Future<(Color, Color)> paint(bool white) async {
          await tester.pumpWidget(
            MaterialApp(
              theme: dark ? ThemeData.dark() : ThemeData.light(),
              home: RepaintBoundary(
                key: key,
                child: GlassScope(
                  tint: tint,
                  darkMix: dark ? 1 : 0,
                  wallpaperPath: 'split',
                  wallpaperRevision: 1,
                  adaptiveInkLight: white,
                  adaptiveInkColor: white ? Colors.white : Colors.black,
                  blurredWallpaper: image,
                  lightTonedWallpaper: image,
                  darkTonedWallpaper: image,
                  child: const GlassCard(child: SizedBox.expand()),
                ),
              ),
            ),
          );
          await tester.pumpAndSettle();
          return (
            await _samplePixel(tester, key, const Offset(80, 60)),
            await _samplePixel(tester, key, const Offset(240, 60)),
          );
        }

        final pixels = await paint(false);
        expect(await paint(true), pixels, reason: 'dark=$dark tint=$tint');
        expect(pixels.$2.computeLuminance(), dark ? lessThan(.3) : greaterThan(.55));
        final range = pixels.$2.g - pixels.$1.g;
        if (tint == 0) clearRange = range;
        if (tint == 1) {
          expect(range, lessThan(clearRange * .55));
          expect(pixels.$2.r - pixels.$2.b, greaterThan(dark ? .10 : .25));
        }
      }
    }
  });

  test('Glass grain fades in continuously at higher tints', () {
    double opacity(double tint) => GlassScope(
      tint: tint,
      wallpaperPath: 'solid',
      wallpaperRevision: 1,
      child: const SizedBox(),
    ).grain?.opacity ?? 0;
    expect(opacity(.25), 0);
    expect(opacity(.65), 0);
    expect(opacity(.825), closeTo(.5, .001));
    expect(opacity(1), 1);
    for (var i = 1; i <= 200; i++) {
      final step = opacity(i / 200) - opacity((i - 1) / 200);
      expect(step, inInclusiveRange(0, .022));
    }
  });

  testWidgets('Glass softens the side shadow inside the rim on white', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(400, 120);
    addTearDown(tester.view.reset);
    final recorder = ui.PictureRecorder();
    ui.Canvas(recorder).drawColor(Colors.white, BlendMode.src);
    final picture = recorder.endRecording();
    final image = (await tester.runAsync(() => picture.toImage(400, 120)))!;
    picture.dispose();
    addTearDown(image.dispose);
    final key = GlobalKey();
    for (final tint in [0.0, .25, .5, 1.0]) {
      await tester.pumpWidget(
        MaterialApp(
          home: RepaintBoundary(
            key: key,
            child: ColoredBox(
              color: Colors.black,
              child: GlassScope(
                tint: tint,
                wallpaperPath: 'white',
                wallpaperRevision: 1,
                blurredWallpaper: image,
                lightTonedWallpaper: image,
                child: const GlassCard(child: SizedBox.expand()),
              ),
            ),
          ),
        ),
      );
      await tester.runAsync(() => ui.FragmentProgram.fromAsset('assets/glass_wallpaper.frag'));
      await tester.pumpAndSettle();
      for (final scale in [1.0, 3.0]) {
        final pixelAt = await _capturePixels(tester, key, pixelRatio: scale);
        final body = pixelAt(const Offset(380, 60) * scale);
        final corner = pixelAt(const Offset(5, 5) * scale);
        expect(body.g, greaterThan(.97));
        expect(corner.g, lessThan(.2));
        for (final vertical in [true, false]) {
          final profile = <double>[];
          for (var i = 0; i <= 12 * scale; i++) {
            final point = vertical
                ? Offset(400 * scale - 1 - i, 60 * scale)
                : Offset(200 * scale, 120 * scale - 1 - i);
            profile.add(pixelAt(point).g);
          }
          final reason = 'tint=$tint scale=$scale vertical=$vertical profile=$profile';
          final inner = profile.skip(scale.toInt()).toList();
          final low = inner.reduce((a, b) => a < b ? a : b);
          expect(profile.first, closeTo(body.g, vertical ? .055 : .025), reason: reason);
          expect(profile.first - low, greaterThan(.01), reason: reason);
          expect(body.g - low, inInclusiveRange(.018, .105), reason: reason);
          expect(profile.last, closeTo(body.g, .02), reason: reason);
          for (var i = 1; i < inner.length; i++) {
            expect((inner[i] - inner[i - 1]).abs(), lessThan(.055), reason: reason);
          }
        }
      }
    }
  });

  testWidgets('Glass balances round controls and gradually restores direction on pills', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(400, 112);
    addTearDown(tester.view.reset);
    const background = Color(0xff888888);
    final recorder = ui.PictureRecorder();
    ui.Canvas(recorder).drawColor(background, BlendMode.src);
    final picture = recorder.endRecording();
    final image = (await tester.runAsync(() => picture.toImage(400, 112)))!;
    picture.dispose();
    addTearDown(image.dispose);
    final key = GlobalKey();
    const widths = [28.0, 30.0, 40.0, 56.0, 112.0];
    Widget control(double width, double radius) => SizedBox(
      width: width,
      height: 28,
      child: GlassCard(radius: radius, padding: EdgeInsets.zero, child: const SizedBox.expand()),
    );
    for (final dark in [false, true]) {
      for (final tint in [0.0, .25, .5, 1.0]) {
        await tester.pumpWidget(
          MaterialApp(
            theme: dark ? ThemeData.dark() : ThemeData.light(),
            home: RepaintBoundary(
              key: key,
              child: ColoredBox(
                color: background,
                child: GlassScope(
                  tint: tint,
                  darkMix: dark ? 1 : 0,
                  wallpaperPath: 'solid',
                  wallpaperRevision: 1,
                  blurredWallpaper: image,
                  lightTonedWallpaper: image,
                  darkTonedWallpaper: image,
                  child: Row(
                    spacing: 8,
                    children: [
                      for (final width in widths) control(width, 14),
                      control(28, 5),
                      const GlassCapsulePill(
                        fill: background,
                        elevated: false,
                        child: SizedBox.square(dimension: 28),
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ),
        );
        await tester.runAsync(() => ui.FragmentProgram.fromAsset('assets/glass_wallpaper.frag'));
        await tester.pumpAndSettle();
        final pixelAt = await _capturePixels(tester, key);
        var x = 0.0;
        double difference(double width) {
          final top = pixelAt(Offset(x + width / 2, 42)).g;
          final bottom = pixelAt(Offset(x + width / 2, 69)).g;
          final left = pixelAt(Offset(x, 56)).g;
          final right = pixelAt(Offset(x + width - 1, 56)).g;
          x += width + 8;
          return (top + bottom - left - right) / 2;
        }

        final gaps = widths.map(difference).toList();
        final reason = 'dark=$dark tint=$tint gaps=$gaps';
        final center = pixelAt(const Offset(14, 56)).g;
        expect(pixelAt(const Offset(0, 56)).g, greaterThan(center + .03), reason: reason);
        expect(gaps.first.abs(), lessThan(.04), reason: reason);
        expect((gaps[1] - gaps.first).abs(), lessThan(.035), reason: reason);
        for (var i = 2; i < gaps.length; i++) {
          expect(gaps[i], greaterThan(gaps[i - 1]), reason: reason);
        }
        expect(gaps.last, greaterThan(dark ? .06 : .10), reason: reason);
        expect(difference(28), greaterThan(dark ? .08 : .10), reason: reason);
        expect(difference(28).abs(), lessThan(.04), reason: reason);
      }
    }
  });

  testWidgets('Capsules without a shader keep the same rim direction', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(200, 40);
    addTearDown(tester.view.reset);
    final key = GlobalKey();
    await tester.pumpWidget(
      MaterialApp(
        home: RepaintBoundary(
          key: key,
          child: const GlassCapsulePill(
            fill: Color(0xff808080),
            elevated: false,
            child: SizedBox.expand(),
          ),
        ),
      ),
    );
    final pixelAt = await _capturePixels(tester, key);
    final center = pixelAt(const Offset(100, 20)).g;
    expect(pixelAt(const Offset(100, 0)).g, greaterThan(center + .06));
    expect(pixelAt(const Offset(100, 39)).g, greaterThan(center + .06));
    expect(pixelAt(const Offset(0, 20)).g, lessThan(center - .03));
    expect(pixelAt(const Offset(199, 20)).g, lessThan(center - .03));
  });

  testWidgets('The thin rim picks up the local color inside the glass', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(400, 120);
    addTearDown(tester.view.reset);
    const background = Color(0xff808080);
    final recorder = ui.PictureRecorder();
    ui.Canvas(recorder)
      ..drawColor(background, BlendMode.src)
      ..drawRect(const Rect.fromLTWH(65, 12, 70, 30), Paint()..color = const Color(0xffffd419))
      ..drawRect(const Rect.fromLTWH(265, 12, 70, 30), Paint()..color = const Color(0xff10bcff));
    final picture = recorder.endRecording();
    final image = (await tester.runAsync(() => picture.toImage(400, 120)))!;
    picture.dispose();
    addTearDown(image.dispose);
    final key = GlobalKey();
    for (final tint in [0.0, .25, .5, 1.0]) {
      await tester.pumpWidget(
        MaterialApp(
          home: RepaintBoundary(
            key: key,
            child: GlassScope(
              tint: tint,
              wallpaperPath: 'colors',
              wallpaperRevision: 1,
              blurredWallpaper: image,
              lightTonedWallpaper: image,
              child: const GlassCard(child: SizedBox.expand()),
            ),
          ),
        ),
      );
      await tester.runAsync(() => ui.FragmentProgram.fromAsset('assets/glass_wallpaper.frag'));
      await tester.pumpAndSettle();
      final pixelAt = await _capturePixels(tester, key);
      final warm = pixelAt(const Offset(100, 0));
      final cool = pixelAt(const Offset(300, 0));
      final neutral = pixelAt(const Offset(200, 0));
      expect(warm.r - warm.b, greaterThan(.12), reason: 'tint=$tint warm=$warm');
      expect(cool.b - cool.r, greaterThan(.12), reason: 'tint=$tint cool=$cool');
      expect(neutral.r, closeTo(neutral.b, .01));
      expect(pixelAt(const Offset(100, 4)).r, closeTo(pixelAt(const Offset(300, 4)).r, .025));
    }
  });

  testWidgets('A refracted stripe moves inside the rim without leaving a second image', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(400, 120);
    addTearDown(tester.view.reset);
    final recorder = ui.PictureRecorder();
    ui.Canvas(recorder)
      ..drawColor(Colors.white, BlendMode.src)
      ..drawRect(const Rect.fromLTWH(390, 0, 3, 120), Paint()..color = Colors.black);
    final picture = recorder.endRecording();
    final image = (await tester.runAsync(() => picture.toImage(400, 120)))!;
    picture.dispose();
    addTearDown(image.dispose);
    final key = GlobalKey();
    await tester.pumpWidget(
      MaterialApp(
        home: RepaintBoundary(
          key: key,
          child: GlassScope(
            tint: .285,
            wallpaperPath: 'stripe',
            wallpaperRevision: 1,
            blurredWallpaper: image,
            lightTonedWallpaper: image,
            child: const GlassCard(child: SizedBox.expand()),
          ),
        ),
      ),
    );
    await tester.runAsync(() => ui.FragmentProgram.fromAsset('assets/glass_wallpaper.frag'));
    await tester.pumpAndSettle();
    final pixelAt = await _capturePixels(tester, key);
    expect(pixelAt(const Offset(399, 60)).g, greaterThan(.945));
    expect(pixelAt(const Offset(396, 60)).g, lessThan(.60));
    expect(pixelAt(const Offset(395, 60)).g, lessThan(.40));
    expect(pixelAt(const Offset(391, 60)).g, greaterThan(.90));
  });

  testWidgets('Glass keeps one opacity through the rim and directional highlights at every tint', (tester) async {
    final disabled = debugDisableShadows;
    debugDisableShadows = false;
    addTearDown(() => debugDisableShadows = disabled);
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(448, 168);
    addTearDown(tester.view.reset);
    final key = GlobalKey();
    for (final dark in [false, true]) {
      final background = dark ? const Color(0xffaaaaaa) : const Color(0xff404040);
      final recorder = ui.PictureRecorder();
      ui.Canvas(recorder).drawColor(background, BlendMode.src);
      final picture = recorder.endRecording();
      final image = (await tester.runAsync(() => picture.toImage(448, 168)))!;
      picture.dispose();
      addTearDown(image.dispose);
      var previous = 0.0;
      for (final tint in [0.0, .25, .285, .32, .5, .75, 1.0]) {
        await tester.pumpWidget(
          MaterialApp(
            theme: dark ? ThemeData.dark() : ThemeData.light(),
            home: RepaintBoundary(
              key: key,
              child: ColoredBox(
                color: background,
                child: GlassScope(
                  tint: tint,
                  darkMix: dark ? 1 : 0,
                  wallpaperPath: 'solid',
                  wallpaperRevision: 1,
                  blurredWallpaper: image,
                  lightTonedWallpaper: image,
                  darkTonedWallpaper: image,
                  child: const Padding(
                    padding: EdgeInsets.all(24),
                    child: GlassCard(child: SizedBox.expand()),
                  ),
                ),
              ),
            ),
          ),
        );
        await tester.runAsync(() => ui.FragmentProgram.fromAsset('assets/glass_wallpaper.frag'));
        await tester.pumpAndSettle();
        final pixelAt = await _capturePixels(tester, key);
        double change(double x, double y) {
          final pixel = pixelAt(Offset(x + 24, y + 24));
          return (pixel.g - background.g).abs();
        }
        final body = change(200, 14);
        expect(body, greaterThan(previous));
        if (tint >= .5) expect(body, greaterThan(.15));
        previous = body;
        expect(change(400, 60), lessThan(.016));
        expect(change(200, 120), lessThan(.028));
        final top = pixelAt(const Offset(224, 24));
        final bottom = pixelAt(const Offset(224, 143));
        final left = pixelAt(const Offset(24, 84));
        final right = pixelAt(const Offset(423, 84));
        final reason = 'dark=$dark tint=$tint';
        final center = pixelAt(const Offset(224, 84));
        for (final rim in [top, bottom]) {
          expect(rim.g - center.g, greaterThan(dark ? .025 : .06), reason: reason);
          if (dark) expect(rim.g - center.g, lessThan(.15), reason: reason);
        }
        for (final rim in [left, right]) {
          expect(rim.g, closeTo(center.g, .05), reason: reason);
        }
        expect(left.g, closeTo(pixelAt(const Offset(25, 84)).g, .055), reason: reason);
        expect(right.g, closeTo(pixelAt(const Offset(422, 84)).g, .055), reason: reason);
        expect(top.g, greaterThan(pixelAt(const Offset(224, 25)).g + .06), reason: reason);
        expect(bottom.g, greaterThan(pixelAt(const Offset(224, 142)).g + .06), reason: reason);
        for (final d in [2, 4, 6, 8, 12, 20]) {
          for (final p in [Offset(24.0 + d, 84), Offset(423.0 - d, 84), Offset(224, 24.0 + d), Offset(224, 143.0 - d)]) {
            expect(pixelAt(p).g, closeTo(center.g, .04), reason: '$reason point=$p');
          }
        }
        expect(pixelAt(const Offset(34, 34)).g, closeTo(center.g, .05), reason: reason);
        expect(change(2, 2), lessThan(.06));
      }
    }
  });

  testWidgets('Dark glass preserves the tone range of a night-mapped wallpaper', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(400, 160);
    addTearDown(tester.view.reset);
    final recorder = ui.PictureRecorder();
    final canvas = ui.Canvas(recorder);
    canvas.drawColor(const Color(0xff9e9e9e), BlendMode.src);
    canvas.drawRect(const Rect.fromLTWH(0, 0, 200, 160), Paint()..color = const Color(0xff707070));
    final picture = recorder.endRecording();
    final image = (await tester.runAsync(() => picture.toImage(400, 160)))!;
    picture.dispose();
    addTearDown(image.dispose);
    final key = GlobalKey();
    final theme = ThemeData.dark();
    var previous = 1.0;
    for (final tint in [0.0, .125, .25, .5, 1.0]) {
      await tester.pumpWidget(
        MaterialApp(
          theme: theme,
          home: RepaintBoundary(
            key: key,
            child: GlassScope(
              tint: tint,
              darkMix: 1,
              wallpaperPath: 'night',
              wallpaperRevision: 1,
              adaptiveInkColor: const Color(0xfff3f5fa),
              adaptiveInkLight: true,
              blurredWallpaper: image,
              darkTonedWallpaper: image,
              child: const GlassCard(child: SizedBox.expand()),
            ),
          ),
        ),
      );
      await tester.runAsync(() => ui.FragmentProgram.fromAsset('assets/glass_wallpaper.frag'));
      await tester.pumpAndSettle();
      final mid = await _samplePixel(tester, key, const Offset(100, 80));
      final bright = await _samplePixel(tester, key, const Offset(300, 80));
      if (tint == 0) {
        expect(bright.g * 255, closeTo(122, 5));
        expect(mid.g * 255, closeTo(89, 5));
      }
      expect(bright.g, greaterThan(mid.g));
      expect(bright.g, lessThan(previous));
      previous = bright.g;
    }
  });

  for (final dark in [false, true]) {
    testWidgets('Scrolling preserves one foreground per label at every tint (dark: $dark)', (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(480, 320);
      addTearDown(tester.view.reset);
      final scroll = ScrollController();
      addTearDown(scroll.dispose);
      final recorder = ui.PictureRecorder();
      final canvas = ui.Canvas(recorder);
      canvas.drawColor(Colors.black, BlendMode.src);
      canvas.drawRect(const Rect.fromLTWH(0, 0, 240, 160), Paint()..color = Colors.white);
      canvas.drawRect(const Rect.fromLTWH(240, 160, 240, 160), Paint()..color = Colors.white);
      final picture = recorder.endRecording();
      final image = (await tester.runAsync(() => picture.toImage(480, 320)))!;
      picture.dispose();
      addTearDown(image.dispose);
      const subtitle = 'A long label across the split';
      for (final tint in [0.0, .125, .25, .5, .75, 1.0]) {
        await tester.pumpWidget(MaterialApp(
          theme: dark ? ThemeData.dark() : ThemeData.light(),
          home: GlassScope(
            tint: tint,
            darkMix: dark ? 1 : 0,
            wallpaperPath: 'split',
            wallpaperRevision: 1,
            lightTonedWallpaper: image,
            darkTonedWallpaper: image,
            blurredWallpaper: image,
            adaptiveInkLight: dark,
            adaptiveInkColor: dark ? Colors.white : Colors.black,
            child: GlassBackdrop(
              child: GlassScrollContent(
                child: ListView(
                  controller: scroll,
                  children: const [
                    SizedBox(height: 180),
                    SettingsSectionHeader('Section', first: true),
                    GlassCard(
                      child: SettingsRow(
                        title: 'Mode',
                        subtitle: subtitle,
                        inline: true,
                        trailing: SizedBox.shrink(),
                      ),
                    ),
                    SizedBox(height: 320),
                  ],
                ),
              ),
            ),
          ),
        ));
        final page = tester.element(find.byType(GlassScrollContent));
        final colors = SingboardColors.of(page);
        for (final offset in [0.0, 80.0, 160.0, 0.0]) {
          scroll.jumpTo(offset);
          await tester.pump();
          await tester.pump(const Duration(milliseconds: 160));
          expect(tester.getTopLeft(find.byType(SettingsSectionHeader)).dy, 180 - offset);
          for (final label in ['Section', 'Mode', subtitle]) {
            final finder = find.text(label);
            final text = tester.widget<Text>(finder);
            expect(GlassScope.of(tester.element(finder)), same(GlassScope.of(page)));
            expect(text.data, label);
            expect(text.style!.color, label == subtitle ? colors.muted : colors.ink);
            expect(text.style!.shadows, anyOf(isNull, isEmpty));
          }
        }
      }
    });
  }

  testWidgets('Headings read their own wallpaper without a halo', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(400, 180);
    addTearDown(tester.view.reset);
    final recorder = ui.PictureRecorder();
    final canvas = ui.Canvas(recorder);
    canvas.drawColor(Colors.white, BlendMode.src);
    canvas.drawRect(const Rect.fromLTWH(200, 0, 200, 180), Paint()..color = Colors.black);
    final picture = recorder.endRecording();
    final image = (await tester.runAsync(() => picture.toImage(400, 180)))!;
    picture.dispose();
    addTearDown(image.dispose);
    await tester.pumpWidget(
      MaterialApp(
        home: GlassScope(
          tint: 0,
          wallpaperPath: 'split',
          wallpaperRevision: 1,
          lightTonedWallpaper: image,
          adaptiveInkLight: true,
          adaptiveInkColor: Colors.white,
          child: const GlassBackdrop(
            child: Row(
              mainAxisAlignment: MainAxisAlignment.spaceAround,
              children: [
                GlassBackdropHeading('Left', style: TextStyle(fontSize: 20)),
                GlassBackdropHeading('Right', style: TextStyle(fontSize: 20)),
              ],
            ),
          ),
        ),
      ),
    );
    double luminance(String text) => tester.widget<Text>(find.text(text)).style!.color!.computeLuminance();
    for (var i = 0; i < 12 && luminance('Left') > .05; i++) {
      await tester.runAsync(() => Future<void>.delayed(const Duration(milliseconds: 20)));
      await tester.pump(const Duration(milliseconds: 60));
    }
    await tester.pumpAndSettle();
    expect(luminance('Left'), lessThan(.05));
    expect(luminance('Right'), greaterThan(.8));
    for (final text in ['Left', 'Right']) {
      expect(tester.renderObject<RenderParagraph>(find.text(text)).text.style?.shadows, anyOf(isNull, isEmpty));
    }
  });

  testWidgets('A page heading leaves wallpaper visible between its letters', (tester) async {
    final key = GlobalKey();
    await tester.pumpWidget(
      MaterialApp(
        home: RepaintBoundary(
          key: key,
          child: const ColoredBox(
            color: Color(0xFF242838),
            child: GlassScope(
              tint: 0,
              wallpaperPath: 'mixed',
              wallpaperRevision: 1,
              adaptiveInkLight: false,
              child: Center(
                child: GlassBackdropHeading('A    B', style: TextStyle(fontSize: 26)),
              ),
            ),
          ),
        ),
      ),
    );
    final center = tester.getCenter(find.text('A    B'));
    final between = await _samplePixel(tester, key, center);
    final background = await _samplePixel(tester, key, center + const Offset(0, 45));
    expect((between.g - background.g).abs(), lessThan(.04));
  });

  testWidgets('White labels keep uniform glass contrast without flattening nearby highlights', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(480, 160);
    addTearDown(tester.view.reset);
    final recorder = ui.PictureRecorder();
    final canvas = ui.Canvas(recorder);
    canvas.drawColor(Colors.white, BlendMode.src);
    canvas.drawRect(const Rect.fromLTWH(220, 0, 100, 160), Paint()..color = const Color(0xff404040));
    final picture = recorder.endRecording();
    final image = (await tester.runAsync(() => picture.toImage(480, 160)))!;
    picture.dispose();
    addTearDown(image.dispose);
    final key = GlobalKey();
    final side = ValueNotifier(false);
    addTearDown(side.dispose);
    await tester.pumpWidget(
      MaterialApp(
        theme: ThemeData.dark(),
        home: RepaintBoundary(
          key: key,
          child: GlassScope(
            tint: .25,
            darkMix: 1,
            darkTonedWallpaper: image,
            wallpaperPath: 'mixed',
            wallpaperRevision: 1,
            adaptiveInkColor: Colors.white,
            adaptiveInkLight: true,
            blurredWallpaper: image,
            lightTonedWallpaper: image,
            child: ValueListenableBuilder<bool>(
              valueListenable: side,
              builder: (_, right, _) => GlassCard(
                padding: const EdgeInsets.symmetric(horizontal: 26),
                child: Align(
                  alignment: right ? Alignment.centerRight : Alignment.centerLeft,
                  child: const Text('A   B', style: TextStyle(fontSize: 16, color: Colors.white)),
                ),
              ),
            ),
          ),
        ),
      ),
    );
    await tester.runAsync(() => ui.FragmentProgram.fromAsset('assets/glass_wallpaper.frag'));
    for (final right in [false, true]) {
      side.value = right;
      await tester.pumpAndSettle();
      final label = tester.getCenter(find.text('A   B'));
      final bounds = tester.getRect(find.text('A   B'));
      final behind = await _samplePixel(tester, key, _afterFirstGlyph(tester, 'A   B'));
      final clear = await _samplePixel(tester, key, Offset(480 - label.dx, label.dy));
      final between = await _samplePixel(tester, key, label);
      expect((between.g - clear.g).abs(), lessThan(.04));
      final outside = await _samplePixel(
        tester,
        key,
        Offset(right ? bounds.left - 12 : bounds.right + 12, label.dy),
      );
      expect((outside.g - clear.g).abs(), lessThan(.04));
      final margin = await _samplePixel(tester, key, Offset(label.dx, 18));
      expect((margin.g - clear.g).abs(), lessThan(.04));
      final mid = await _samplePixel(tester, key, const Offset(265, 80));
      expect(1.05 / (behind.computeLuminance() + .05), greaterThanOrEqualTo(4.5));
      expect(clear.g - mid.g, greaterThan(.17));
      expect(clear.g, greaterThan(.38));
      expect(1.05 / (clear.computeLuminance() + .05), greaterThanOrEqualTo(4.5));
    }
  });

  testWidgets('上方卡片展开将下方玻璃卡片挤出底部再收回时，背景保持实时对齐不出现拉伸', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(360, 600);
    addTearDown(tester.view.reset);

    final wallpaper = (await tester.runAsync(
      () => _buildVerticalBandImage(360, 600),
    ))!;
    addTearDown(wallpaper.dispose);

    final rootKey = GlobalKey();
    final lastCardKey = GlobalKey();
    var topHeight = 120.0;
    late StateSetter setPageState;

    await tester.pumpWidget(
      MaterialApp(
        home: RepaintBoundary(
          key: rootKey,
          child: GlassScope(
            tint: 0.0,
            wallpaperPath: 'test.png',
            wallpaperRevision: 1,
            sourceWallpaper: wallpaper,
            blurredWallpaper: wallpaper,
            child: StatefulBuilder(
              builder: (context, setState) {
                setPageState = setState;
                return ListView.builder(
                  padding: const EdgeInsets.all(12),
                  itemCount: 2,
                  itemBuilder: (_, index) {
                    if (index == 0) {
                      return Padding(
                        padding: const EdgeInsets.only(bottom: 12),
                        child: GlassCard(
                          padding: EdgeInsets.zero,
                          child: AnimatedSize(
                            alignment: Alignment.topCenter,
                            duration: const Duration(milliseconds: 260),
                            child: SizedBox(
                              height: topHeight,
                              width: double.infinity,
                            ),
                          ),
                        ),
                      );
                    }
                    return GlassCard(
                      key: lastCardKey,
                      padding: EdgeInsets.zero,
                      child: const SizedBox(
                        height: 120,
                        width: double.infinity,
                      ),
                    );
                  },
                );
              },
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    final initialCenter = tester.getCenter(find.byKey(lastCardKey));
    final initialColor = await _samplePixel(tester, rootKey, initialCenter);
    expect(initialColor.r, greaterThan(0.7));
    expect(initialColor.g, lessThan(0.3));
    expect(initialColor.b, lessThan(0.3));

    setPageState(() => topHeight = 360.0);
    await tester.pump();
    for (var i = 0; i < 20; i++) {
      await tester.pump(const Duration(milliseconds: 16));
    }

    final midCenter = tester.getCenter(find.byKey(lastCardKey));
    final midColor = await _samplePixel(tester, rootKey, midCenter);
    expect(midColor.g, greaterThan(0.7));
    expect(midColor.r, lessThan(0.3));
    expect(midColor.b, lessThan(0.3));

    setPageState(() => topHeight = 900.0);
    await tester.pump();
    for (var i = 0; i < 20; i++) {
      await tester.pump(const Duration(milliseconds: 16));
    }

    setPageState(() => topHeight = 120.0);
    await tester.pump();
    for (var i = 0; i < 20; i++) {
      await tester.pump(const Duration(milliseconds: 16));
    }

    final restoredCenter = tester.getCenter(find.byKey(lastCardKey));
    expect(restoredCenter.dy, closeTo(initialCenter.dy, 1.0));
    final restoredColor = await _samplePixel(tester, rootKey, restoredCenter);
    expect(restoredColor.r, greaterThan(0.7));
    expect(restoredColor.g, lessThan(0.3));
    expect(restoredColor.b, lessThan(0.3));
    expect(tester.takeException(), isNull);
  });

  testWidgets('默认极光背景在未设置壁纸时也能生成模糊背景并正常渲染液态玻璃卡片', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(360, 600);
    addTearDown(tester.view.reset);

    ui.Image? observedBlur;
    var dark = false;
    late StateSetter setHostState;

    await tester.pumpWidget(
      StatefulBuilder(
        builder: (_, setState) {
          setHostState = setState;
          return MaterialApp(
            theme: ThemeData(
              brightness: dark ? Brightness.dark : Brightness.light,
            ),
            home: GlassEnvironment(
              tint: 0.25,
              wallpaperPath: null,
              wallpaperRevision: 0,
              child: GlassBackdrop(
                child: Builder(
                  builder: (context) {
                    observedBlur = GlassScope.of(context).blurredWallpaper;
                    return const Center(
                      child: SizedBox(
                        width: 240,
                        height: 120,
                        child: GlassCard(child: SizedBox.expand()),
                      ),
                    );
                  },
                ),
              ),
            ),
          );
        },
      ),
    );
    await tester.runAsync(() async {
      await Future<void>.delayed(const Duration(milliseconds: 50));
    });
    await tester.pump();
    final lightBlur = observedBlur;
    expect(lightBlur, isNotNull);

    setHostState(() => dark = true);
    await tester.pumpAndSettle();
    await tester.runAsync(() async {
      await Future<void>.delayed(const Duration(milliseconds: 50));
    });
    await tester.pump();
    expect(observedBlur, isNotNull);
    expect(identical(observedBlur, lightBlur), isFalse);
    expect(tester.takeException(), isNull);
  });

  test('文字颜色不改变浅色和深色玻璃的材质', () {
    for (final dark in [false, true]) {
      final theme = SingboardColors(dark, wallpaper: true);
      final inverted = SingboardColors(dark, wallpaper: true, adaptiveInkLight: !dark);
      expect(inverted.glassRgb, theme.glassRgb);
      expect(inverted.floatingGlassRgb, theme.floatingGlassRgb);
      expect(inverted.controlGlassRgb, theme.controlGlassRgb);
      expect(inverted.popoverGlassRgb, theme.popoverGlassRgb);
      for (var step = 0; step <= 200; step++) {
        GlassScope scope(bool light) => GlassScope(
          tint: step / 200,
          darkMix: dark ? 1 : 0,
          wallpaperPath: 'test.png',
          wallpaperRevision: 1,
          adaptiveInkLight: light,
          lightAdaptiveInkLight: light,
          child: const SizedBox.shrink(),
        );
        expect(scope(true).cardAlpha(dark), scope(false).cardAlpha(dark));
        expect(scope(true).floatingAlpha(dark), scope(false).floatingAlpha(dark));
        expect(scope(true).controlAlphaFor(dark), scope(false).controlAlphaFor(dark));
      }
    }
  });

  test('玻璃浓度逐级生效，高对比度下接近不透明', () {
    GlassScope scope(double tint, {bool highContrast = false}) => GlassScope(
      tint: tint,
      wallpaperPath: 'test.png',
      wallpaperRevision: 1,
      adaptiveInkLight: true,
      lightAdaptiveInkLight: true,
      highContrast: highContrast,
      child: const SizedBox.shrink(),
    );
    for (final highContrast in [false, true]) {
      final min = highContrast ? glassSolidFloor : GlassScope.lightCardBase(0);
      var previous = 0.0;
      for (var i = 0; i <= 20; i++) {
        final alpha = scope(i / 20, highContrast: highContrast).cardAlpha(false);
        expect(alpha, greaterThanOrEqualTo(min - 0.001));
        expect(alpha, greaterThan(previous));
        previous = alpha;
      }
      expect(previous, lessThanOrEqualTo(glassSolidAlphaMax));
    }
    expect(scope(0, highContrast: true).popoverAlpha(false), glassSolidFloor);
  });

  testWidgets('暂停是单独的圆钮，与文字操作分开', (tester) async {
    await tester.pumpWidget(
      MaterialApp(
        home: GlassScope(
          tint: 0.25,
          wallpaperPath: null,
          wallpaperRevision: 0,
          child: Center(
            child: GlassCapsule(
              children: [GlassCapsulePlayback(paused: false, onTap: () {})],
            ),
          ),
        ),
      ),
    );
    final size = tester.getSize(find.byType(GlassCapsule));
    expect(size.width, size.height);
    expect(tester.widget<Tooltip>(find.byType(Tooltip)).message, '暂停刷新');
  });

  testWidgets('卡片内的控件不再叠加玻璃层，悬浮控件和卡片外的控件保留玻璃', (tester) async {
    final recorder = ui.PictureRecorder();
    ui.Canvas(recorder).drawColor(Colors.white, BlendMode.src);
    final image = (await tester.runAsync(() => recorder.endRecording().toImage(8, 8)))!;
    addTearDown(image.dispose);
    int layers() => tester.allWidgets
        .where((widget) => widget.runtimeType.toString() == '_WallpaperGlass')
        .length;
    Future<void> pump(Widget child) => tester.pumpWidget(
      MaterialApp(
        home: GlassScope(
          tint: 0.25,
          wallpaperPath: 'test.png',
          wallpaperRevision: 1,
          blurredWallpaper: image,
          child: Center(child: child),
        ),
      ),
    );
    const label = SizedBox(width: 40, height: 20);
    await pump(const GlassControl(child: label));
    expect(layers(), 1);
    await pump(const GlassCard(child: GlassControl(child: label)));
    expect(layers(), 1);
    await pump(
      const GlassCard(child: GlassBackdropPill('状态', style: TextStyle(fontSize: 12))),
    );
    expect(layers(), 1);
    await pump(const GlassCard(child: GlassControl(floating: true, child: label)));
    expect(layers(), 2);
  });

  testWidgets('深色、浅色和分区壁纸往返调节浓度时玻璃跟随主题、文字适应合成背景', (tester) async {
    final dir = Directory.systemTemp.createTempSync('singboard-glass-');
    addTearDown(() => dir.deleteSync(recursive: true));
    for (final (darkWidth, dim) in [(0, false), (16, false), (32, false), (32, true)]) {
      final file = File('${dir.path}/$darkWidth-$dim.png');
      await tester.runAsync(() async {
        final recorder = ui.PictureRecorder();
        final canvas = Canvas(recorder);
        canvas.drawColor(const Color(0xFFF0E8F5), BlendMode.src);
        canvas.drawRect(
          Rect.fromLTWH(0, 0, darkWidth.toDouble(), 32),
          Paint()..color = dim ? const Color(0xFF4A4E52) : const Color(0xFF181228),
        );
        final picture = recorder.endRecording();
        final image = await picture.toImage(32, 32);
        final data = await image.toByteData(format: ui.ImageByteFormat.png);
        image.dispose();
        picture.dispose();
        await file.writeAsBytes(data!.buffer.asUint8List());
      });

      for (final dark in [false, true]) {
        final tint = ValueNotifier(0.25);
        addTearDown(tint.dispose);
        late GlassScope scope;
        late SingboardColors colors;
        await tester.pumpWidget(
          MaterialApp(
            key: ValueKey((darkWidth, dark)),
            theme: ThemeData(
              brightness: dark ? Brightness.dark : Brightness.light,
            ),
            home: ValueListenableBuilder<double>(
              valueListenable: tint,
              builder: (_, value, child) => GlassEnvironment(
                tint: value,
                wallpaperPath: file.path,
                wallpaperRevision: 1,
                child: child!,
              ),
              child: Builder(
                builder: (context) {
                  scope = GlassScope.of(context);
                  colors = SingboardColors.of(context);
                  return const SizedBox.shrink();
                },
              ),
            ),
          ),
        );
        for (var i = 0; i < 100 && scope.adaptiveInkLight == null; i++) {
          await tester.runAsync(
            () => Future<void>.delayed(const Duration(milliseconds: 10)),
          );
          await tester.pump();
        }
        expect(scope.adaptiveInkLight, dark || darkWidth > 0);
        final ink = colors.ink;
        final glass = SingboardColors(dark).glassRgb;
        final floating = SingboardColors(dark).floatingGlassRgb;
        var previousCard = 0.0;
        var previousFloat = 0.0;
        for (var step = 0; step <= 200; step++) {
          tint.value = (step <= 100 ? step : 200 - step) / 100;
          await tester.pump();
          expect(scope.tint, tint.value);
          if (tint.value <= .25) expect(colors.ink, ink);
          if (dim && tint.value == .5) expect(colors.usesLightInk, dark);
          if (tint.value >= .8) expect(colors.usesLightInk, dark);
          final reference = GlassScope(
            tint: tint.value,
            darkMix: dark ? 1 : 0,
            wallpaperPath: null,
            wallpaperRevision: 0,
            child: const SizedBox.shrink(),
          );
          expect(scope.cardAlpha(dark), reference.cardAlpha(dark));
          expect(scope.floatingAlpha(dark), reference.floatingAlpha(dark));
          expect(scope.controlAlphaFor(dark), reference.controlAlphaFor(dark));
          expect(scope.popoverAlpha(dark), reference.popoverAlpha(dark));
          expect(colors.glassRgb, glass);
          expect(colors.floatingGlassRgb, floating);
          final card = scope.cardAlpha(dark);
          final bar = scope.floatingAlpha(dark);
          final (base, span, floor) = dark ? (.14, .68, .62) : (.05, .75, .58);
          expect((scope.popoverAlpha(dark) - floor) / .26, closeTo((card - base) / span, .00001));
          expect(bar, card);
          expect(scope.controlAlphaFor(dark), card);
          if (step <= 100) {
            expect(card, greaterThanOrEqualTo(previousCard));
            expect(bar, greaterThanOrEqualTo(previousFloat));
          } else {
            expect(card, lessThanOrEqualTo(previousCard));
            expect(bar, lessThanOrEqualTo(previousFloat));
          }
          previousCard = card;
          previousFloat = bar;
        }
      }
    }
  });

  testWidgets('GlassHeaderPill 阴影镂空内部不使胶囊变黑，且 GlassTopScrollEdge 使用窄条渐隐避免全屏离屏层', (
    tester,
  ) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(360, 600);
    addTearDown(tester.view.reset);

    final rootKey = GlobalKey();
    final pillKey = GlobalKey();
    final edgeKey = GlobalKey();
    ui.Image? lightBackdrop;
    ui.Image? darkBackdrop;

    await tester.pumpWidget(
      MaterialApp(
        theme: ThemeData(brightness: Brightness.dark),
        home: RepaintBoundary(
          key: rootKey,
          child: GlassEnvironment(
            tint: 0.25,
            wallpaperPath: null,
            wallpaperRevision: 0,
            child: Builder(
              builder: (context) {
                final scope = GlassScope.of(context);
                lightBackdrop = scope.lightTonedWallpaper;
                darkBackdrop = scope.darkTonedWallpaper;
                return GlassBackdrop(
                  child: Stack(
                    children: [
                      Positioned.fill(
                        child: GlassTopScrollEdge(
                          key: edgeKey,
                          progress: 1.0,
                          topInset: 24,
                          child: const ColoredBox(color: Color(0xFF00AAFF)),
                        ),
                      ),
                      Positioned(
                        top: 80,
                        left: 40,
                        child: GlassHeaderPill(
                          key: pillKey,
                          height: 34,
                          padding: const EdgeInsets.symmetric(horizontal: 16),
                          child: const SizedBox(width: 48, height: 16),
                        ),
                      ),
                    ],
                  ),
                );
              },
            ),
          ),
        ),
      ),
    );
    await tester.runAsync(() async {
      await Future<void>.delayed(const Duration(milliseconds: 80));
    });
    await tester.pumpAndSettle();

    expect(lightBackdrop, isNotNull);
    expect(darkBackdrop, isNotNull);

    final edgeRender =
        edgeKey.currentContext!.findRenderObject()! as RenderProxyBox;
    expect(edgeRender.debugLayer, isNull);

    final pillCenter = tester.getCenter(find.byKey(pillKey));
    final pillColor = await _samplePixel(tester, rootKey, pillCenter);
    expect(pillColor.b, greaterThan(0.55));
    expect(tester.takeException(), isNull);
  });

  testWidgets('GlassCard 裁切子内容与折线至圆角内，不溢出到圆角外部', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(360, 200);
    addTearDown(tester.view.reset);

    final wallpaper = (await tester.runAsync(
      () => _buildVerticalBandImage(360, 200),
    ))!;
    addTearDown(wallpaper.dispose);

    final rootKey = GlobalKey();
    final cardKey = GlobalKey();

    await tester.pumpWidget(
      MaterialApp(
        theme: ThemeData(brightness: Brightness.dark),
        home: RepaintBoundary(
          key: rootKey,
          child: ColoredBox(
            color: const Color(0xFF000000),
            child: GlassScope(
              tint: 0.25,
              darkMix: 1.0,
              wallpaperPath: 'test.png',
              wallpaperRevision: 1,
              sourceWallpaper: wallpaper,
              blurredWallpaper: wallpaper,
              child: Center(
                child: SizedBox(
                  width: 180,
                  height: 90,
                  child: GlassCard(
                    key: cardKey,
                    padding: EdgeInsets.zero,
                    radius: 18,
                    child: Column(
                      children: [
                        const Expanded(child: SizedBox.expand()),
                        SizedBox(
                          height: 30,
                          width: double.infinity,
                          child: CustomPaint(
                            painter: MiniSparkPainter(
                              samples: List.filled(60, 0),
                              floor: 100,
                              color: const Color(0xFF00FF00),
                            ),
                          ),
                        ),
                      ],
                    ),
                  ),
                ),
              ),
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();

    final rect = tester.getRect(find.byKey(cardKey));
    final outsideCorner = await _samplePixel(
      tester,
      rootKey,
      Offset(rect.right - 1.5, rect.bottom - 1.5),
    );
    expect(outsideCorner.g, lessThan(0.15));
    expect(tester.takeException(), isNull);
  });
}
