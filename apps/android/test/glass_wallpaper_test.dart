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
  final data = await tester.runAsync<ByteData?>(() async {
    final boundary =
        boundaryKey.currentContext!.findRenderObject()! as RenderRepaintBoundary;
    final image = await boundary.toImage();
    try {
      return await image.toByteData(format: ui.ImageByteFormat.rawRgba);
    } finally {
      image.dispose();
    }
  });
  final boundary =
      boundaryKey.currentContext!.findRenderObject()! as RenderRepaintBoundary;
  final bytes = data!;
  final width = boundary.size.width.round();
  final x = position.dx.round().clamp(0, width - 1);
  final y = position.dy.round().clamp(0, boundary.size.height.round() - 1);
  final offset = (y * width + x) * 4;
  return Color.fromARGB(
    bytes.getUint8(offset + 3),
    bytes.getUint8(offset),
    bytes.getUint8(offset + 1),
    bytes.getUint8(offset + 2),
  );
}

void main() {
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
      final initial = type == GlassTintSliderWidget ? .25 : .2;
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
    expect(savedTint, 0.5);
    expect(savedFont, closeTo(1.15, .001));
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

  test('浅色模式触发白字时使用轻暗透玻璃且弹窗仍保持浅色白玻璃', () {
    const smokedColors = SingboardColors(
      false,
      wallpaper: true,
      adaptiveInkLight: true,
      adaptiveInkColor: Color(0xFFF9FAFC),
    );
    expect(smokedColors.glassRgb, const Color(0xFF0E121C));
    expect(smokedColors.floatingGlassRgb, const Color(0xFF101420));
    expect(smokedColors.controlGlassRgb, const Color(0xFF0C101A));
    expect(smokedColors.popoverGlassRgb, const Color(0xFFFFFFFF));

    const brightColors = SingboardColors(
      false,
      wallpaper: true,
      adaptiveInkLight: false,
      adaptiveInkColor: Color(0xFF1C1C1E),
    );
    expect(brightColors.glassRgb, const Color(0xFFFFFFFF));
    expect(brightColors.floatingGlassRgb, const Color(0xFFFFFFFF));

    const smokedScope = GlassScope(
      tint: 0.25,
      wallpaperPath: 'test.png',
      wallpaperRevision: 1,
      busyBackdrop: true,
      adaptiveInkLight: true,
      lightAdaptiveInkLight: true,
      child: SizedBox.shrink(),
    );
    expect(smokedScope.cardAlpha(false), greaterThan(0.24));
    expect(smokedScope.cardAlpha(false), lessThan(0.30));

    const brightScope = GlassScope(
      tint: 0.25,
      wallpaperPath: 'test.png',
      wallpaperRevision: 1,
      adaptiveInkLight: false,
      lightAdaptiveInkLight: false,
      child: SizedBox.shrink(),
    );
    expect(brightScope.cardAlpha(false), lessThan(0.16));
  });

  testWidgets('深色、浅色和分区壁纸往返调节玻璃浓度时保持文字和玻璃明暗方向', (tester) async {
    final dir = Directory.systemTemp.createTempSync('singboard-glass-');
    addTearDown(() => dir.deleteSync(recursive: true));
    for (final darkWidth in [0, 16, 32]) {
      final file = File('${dir.path}/$darkWidth.png');
      await tester.runAsync(() async {
        final recorder = ui.PictureRecorder();
        final canvas = Canvas(recorder);
        canvas.drawColor(const Color(0xFFF0E8F5), BlendMode.src);
        canvas.drawRect(
          Rect.fromLTWH(0, 0, darkWidth.toDouble(), 32),
          Paint()..color = const Color(0xFF181228),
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
        final glass = colors.glassRgb;
        final floating = colors.floatingGlassRgb;
        var previousCard = 0.0;
        var previousFloat = 0.0;
        for (var step = 0; step <= 200; step++) {
          tint.value = (step <= 100 ? step : 200 - step) / 100;
          await tester.pump();
          expect(scope.tint, tint.value);
          expect(colors.ink, ink);
          expect(colors.glassRgb, glass);
          expect(colors.floatingGlassRgb, floating);
          final card = scope.cardAlpha(dark);
          final bar = scope.floatingAlpha(dark);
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
