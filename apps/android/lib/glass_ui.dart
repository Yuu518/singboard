import 'dart:async';
import 'dart:io';
import 'dart:math' as math;
import 'dart:ui' as ui;

import 'package:material_ui/material_ui.dart';
import 'package:flutter_svg/flutter_svg.dart';
import 'package:flutter/foundation.dart' show ValueListenable;
import 'package:flutter/rendering.dart'
    show AnnotationResult, ContainerLayer, Layer, RenderProxyBox, ShaderMaskLayer;
import 'package:flutter/scheduler.dart' show Ticker;
import 'package:flutter/services.dart' show HapticFeedback;

part 'glass_navigation.dart';
part 'glass_filter.dart';
part 'glass_feedback.dart';

class PanelIcon extends StatelessWidget {
  final String name;
  final double size;
  final Color color;

  const PanelIcon(this.name, {super.key, required this.size, required this.color});

  @override
  Widget build(BuildContext context) => Center(widthFactor: 1, heightFactor: 1, child: SizedBox.square(
    dimension: size,
    child: SvgPicture.asset('assets/icons/$name.svg',
      width: size, height: size, excludeFromSemantics: true,
      colorFilter: ColorFilter.mode(color, BlendMode.srcIn)),
  ));
}

class SpinningPanelIcon extends StatefulWidget {
  final String name;
  final double size;
  final Color color;
  final bool spinning;

  const SpinningPanelIcon(
    this.name, {
    super.key,
    required this.size,
    required this.color,
    required this.spinning,
  });

  @override
  State<SpinningPanelIcon> createState() => _SpinningPanelIconState();
}

class _SpinningPanelIconState extends State<SpinningPanelIcon>
    with SingleTickerProviderStateMixin {
  late final AnimationController _controller = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 850),
  );

  @override
  void initState() {
    super.initState();
    if (widget.spinning) _controller.repeat();
  }

  @override
  void didUpdateWidget(SpinningPanelIcon old) {
    super.didUpdateWidget(old);
    if (widget.spinning && !old.spinning) {
      _controller.repeat();
    } else if (!widget.spinning && old.spinning) {
      final rem = 1.0 - _controller.value;
      if (rem > 0.02) {
        _controller
            .animateTo(
              1.0,
              duration: Duration(milliseconds: (rem * 500).round().clamp(80, 500)),
              curve: Curves.easeOut,
            )
            .then((_) {
              if (mounted && !widget.spinning) _controller.value = 0;
            });
      } else {
        _controller.stop();
        _controller.value = 0;
      }
    }
  }

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return RotationTransition(
      turns: _controller,
      child: PanelIcon(widget.name, size: widget.size, color: widget.color),
    );
  }
}

class GlassCapsulePill extends StatelessWidget {
  final Widget child;
  final Color? fill;
  final double specular;
  final bool elevated;
  final VoidCallback? onTap;

  const GlassCapsulePill({
    super.key,
    required this.child,
    this.fill,
    this.specular = 0.85,
    this.elevated = true,
    this.onTap,
  });

  @override
  Widget build(BuildContext context) {
    final c = SingboardColors.of(context);
    final bg =
        fill ??
        (c.dark ? const Color(0x42121724) : const Color(0x33FFFFFF));
    return DecoratedBox(
      decoration: BoxDecoration(
        color: bg,
        borderRadius: BorderRadius.circular(999),
        boxShadow: elevated
            ? [
                BoxShadow(
                  color: c.dark ? const Color(0x61000000) : const Color(0x1F000000),
                  offset: const Offset(0, 2),
                  blurRadius: 10,
                  spreadRadius: -3,
                ),
              ]
            : null,
      ),
      child: CustomPaint(
        foregroundPainter: _GlassRimPainter(
          radius: 999,
          dark: c.dark,
          specular: specular,
        ),
        child: ClipRRect(
          borderRadius: BorderRadius.circular(999),
          child: Material(
            type: MaterialType.transparency,
            child: onTap != null
                ? InkWell(
                    borderRadius: BorderRadius.circular(999),
                    onTap: onTap,
                    child: child,
                  )
                : child,
          ),
        ),
      ),
    );
  }
}

class GlassBackdropActionPill extends StatelessWidget {
  final Widget icon;
  final String label;
  final bool active;
  final bool disabled;
  final String? tooltip;
  final String? semanticsLabel;
  final VoidCallback? onTap;

  const GlassBackdropActionPill({
    super.key,
    required this.icon,
    required this.label,
    this.active = false,
    this.disabled = false,
    this.tooltip,
    this.semanticsLabel,
    this.onTap,
  });

  @override
  Widget build(BuildContext context) {
    final c = SingboardColors.of(context);
    final scope = GlassScope.of(context);
    final t = scope.tint.clamp(0.0, 1.0);
    final lens = _glassLensStrength(t);
    final fg = active ? c.selectionInk : c.ink;
    final baseBg = scope.hasWallpaper
        ? c.floatingGlassRgb.withValues(alpha: scope.floatingAlpha(c.dark))
        : (c.dark ? const Color(0x42121724) : const Color(0x52FFFFFF));
    final bg = active ? Color.alphaBlend(c.primarySoft, baseBg) : baseBg;
    final rimPainter = _GlassRimPainter(
      radius: 999,
      dark: c.dark,
      darkMix: scope.darkMix,
      specular: lens,
      borderColor: active ? c.selectionBorder.withValues(alpha: 0.6) : null,
    );
    final interactive = !disabled && onTap != null;
    final inner = CustomPaint(
      foregroundPainter: rimPainter,
      child: ClipRRect(
        borderRadius: BorderRadius.circular(999),
        child: DecoratedBox(
          decoration: BoxDecoration(
            color: bg,
            image: scope.hasWallpaper ? scope.grain : null,
            borderRadius: BorderRadius.circular(999),
          ),
          child: Material(
            type: MaterialType.transparency,
            child: InkWell(
              borderRadius: BorderRadius.circular(999),
              onTap: interactive ? onTap : null,
              child: Container(
                constraints: const BoxConstraints(minHeight: 32),
                padding: const EdgeInsets.symmetric(
                  horizontal: 11,
                  vertical: 5,
                ),
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    icon,
                    const SizedBox(width: 5),
                    Text(
                      label,
                      style: TextStyle(
                        fontSize: 12,
                        height: 1.2,
                        fontWeight: FontWeight.w500,
                        color: fg,
                        fontFeatures: const [FontFeature.tabularFigures()],
                      ),
                    ),
                  ],
                ),
              ),
            ),
          ),
        ),
      ),
    );
    final wallpaper = scope.blurredWallpaper;
    final glass = wallpaper != null
        ? _WallpaperGlass(
            image: wallpaper,
            prevImage: scope.prevBlurredWallpaper,
            radius: 999,
            tint: t,
            refract: true,
            child: inner,
          )
        : inner;
    Widget pill = Opacity(
      opacity: !active && disabled ? 0.45 : 1.0,
      child: _GlassPressScale(
        enabled: interactive,
        child: DecoratedBox(
          decoration: BoxDecoration(
            borderRadius: BorderRadius.circular(999),
            boxShadow: [
              BoxShadow(
                color: c.dark
                    ? const Color(0x61000000)
                    : const Color(0x1F000000),
                offset: const Offset(0, 2),
                blurRadius: 10,
                spreadRadius: -3,
              ),
            ],
          ),
          child: glass,
        ),
      ),
    );
    if (tooltip != null && tooltip!.isNotEmpty) {
      pill = Tooltip(message: tooltip!, child: pill);
    }
    return Semantics(
      button: true,
      enabled: interactive,
      label: semanticsLabel ?? tooltip ?? label,
      child: pill,
    );
  }
}

class _GlassPressScale extends StatefulWidget {
  final Widget child;
  final bool enabled;

  const _GlassPressScale({
    required this.child,
    this.enabled = true,
  });

  @override
  State<_GlassPressScale> createState() => _GlassPressScaleState();
}

class _GlassPressScaleState extends State<_GlassPressScale> {
  bool _pressed = false;

  void _setPressed(bool value) {
    if (_pressed == value) return;
    setState(() => _pressed = value);
  }

  @override
  Widget build(BuildContext context) {
    if (!widget.enabled || MediaQuery.disableAnimationsOf(context)) {
      return widget.child;
    }
    return Listener(
      behavior: HitTestBehavior.translucent,
      onPointerDown: (_) => _setPressed(true),
      onPointerUp: (_) => _setPressed(false),
      onPointerCancel: (_) => _setPressed(false),
      child: AnimatedScale(
        scale: _pressed ? 1.045 : 1.0,
        duration: Duration(milliseconds: _pressed ? 110 : 260),
        curve: _pressed
            ? Curves.easeOutCubic
            : const _LiquidSpringCurve(damping: 0.72, frequency: 13.0),
        child: Stack(
          clipBehavior: Clip.none,
          children: [
            widget.child,
            Positioned.fill(
              child: IgnorePointer(
                child: AnimatedOpacity(
                  opacity: _pressed ? 1.0 : 0.0,
                  duration: const Duration(milliseconds: 120),
                  child: DecoratedBox(
                    decoration: BoxDecoration(
                      borderRadius: BorderRadius.circular(999),
                      gradient: LinearGradient(
                        begin: Alignment.topLeft,
                        end: Alignment.bottomRight,
                        colors: [
                          Colors.white.withValues(alpha: 0.22),
                          Colors.white.withValues(alpha: 0.04),
                        ],
                      ),
                    ),
                  ),
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class SpeedtestActionPill extends StatelessWidget {
  final (int, int)? progress;
  final bool busy;
  final bool compact;
  final String? tooltip;
  final VoidCallback? onTap;

  const SpeedtestActionPill({
    super.key,
    this.progress,
    this.busy = false,
    this.compact = false,
    this.tooltip,
    this.onTap,
  });

  @override
  Widget build(BuildContext context) {
    final c = SingboardColors.of(context);
    final lightOnLight = !c.dark && c.usesLightInk;
    final isBusy = progress != null || busy;
    final busyFg = lightOnLight
        ? const Color(0xFF9BD0FF)
        : (c.dark ? const Color(0xFF7CC0FF) : const Color(0xFF004EA8));
    final textFg = isBusy ? busyFg : c.ink;
    final iconFg = isBusy ? busyFg : c.ink.withValues(alpha: 0.78);
    final bg = isBusy
        ? (lightOnLight
              ? const Color(0x3D0A84FF)
              : (c.dark ? const Color(0x290A84FF) : const Color(0x1F007AFF)))
        : lightOnLight
        ? const Color(0x380E121C)
        : (c.dark ? const Color(0x14FFFFFF) : const Color(0x33FFFFFF));
    final fillGradient = LinearGradient(
      begin: Alignment.centerLeft,
      end: Alignment.centerRight,
      colors: c.dark
          ? const [Color(0x3D0A84FF), Color(0x6162AFFF)]
          : const [Color(0x29007AFF), Color(0x47007AFF)],
    );
    final ratio = progress != null
        ? (progress!.$1 / math.max(1, progress!.$2)).clamp(0.15, 1.0)
        : 0.62;
    final label = progress != null
        ? '${progress!.$1}/${progress!.$2}'
        : (busy ? '测速中' : '测速');
    final iconSize = compact ? 11.5 : 13.0;

    Widget pill = DecoratedBox(
      decoration: BoxDecoration(
        color: bg,
        borderRadius: BorderRadius.circular(999),
        boxShadow: [
          BoxShadow(
            color: c.dark ? const Color(0x61000000) : const Color(0x1F000000),
            offset: const Offset(0, 2),
            blurRadius: 10,
            spreadRadius: -3,
          ),
        ],
      ),
      child: CustomPaint(
        foregroundPainter: _GlassRimPainter(
          radius: 999,
          dark: c.dark,
          specular: 0.85,
        ),
        child: ClipRRect(
          borderRadius: BorderRadius.circular(999),
          child: Stack(
            children: [
              if (isBusy)
                Positioned.fill(
                  child: Align(
                    alignment: Alignment.centerLeft,
                    child: AnimatedFractionallySizedBox(
                      duration: const Duration(milliseconds: 260),
                      curve: const Cubic(0.2, 0.8, 0.2, 1),
                      widthFactor: ratio,
                      heightFactor: 1,
                      child: DecoratedBox(
                        decoration: BoxDecoration(gradient: fillGradient),
                      ),
                    ),
                  ),
                ),
              Material(
                type: MaterialType.transparency,
                child: InkWell(
                  borderRadius: BorderRadius.circular(999),
                  onTap: isBusy ? null : onTap,
                  child: Padding(
                    padding: EdgeInsets.fromLTRB(
                      compact ? 7.5 : 9,
                      compact ? 3 : 4.5,
                      compact ? 9 : 10,
                      compact ? 3 : 4.5,
                    ),
                    child: Row(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        if (isBusy)
                          SizedBox.square(
                            dimension: iconSize,
                            child: CircularProgressIndicator(
                              strokeWidth: 1.6,
                              color: iconFg,
                            ),
                          )
                        else
                          PanelIcon('bolt', size: iconSize, color: iconFg),
                        const SizedBox(width: 4.5),
                        Text(
                          label,
                          style: TextStyle(
                            fontSize: 12,
                            height: 1.2,
                            fontWeight: FontWeight.w500,
                            color: textFg,
                            fontFeatures: const [FontFeature.tabularFigures()],
                          ),
                        ),
                      ],
                    ),
                  ),
                ),
              ),
            ],
          ),
        ),
      ),
    );

    pill = _GlassPressScale(enabled: !isBusy && onTap != null, child: pill);
    if (tooltip != null) {
      pill = Tooltip(message: tooltip!, child: pill);
    }
    return pill;
  }
}

double panelGutter(BuildContext context) => MediaQuery.sizeOf(context).width >= 768 ? 24 : 12;

class SingboardColors {
  final bool dark;
  final bool wallpaper;
  final bool? adaptiveInkLight;
  final Color? adaptiveInkColor;
  final double? _mix;
  final SingboardColors? _lightPeer;
  final SingboardColors? _darkPeer;
  const SingboardColors(
    this.dark, {
    this.wallpaper = false,
    this.adaptiveInkLight,
    this.adaptiveInkColor,
    double? darkMix,
    SingboardColors? lightPeer,
    SingboardColors? darkPeer,
  }) : _mix = darkMix,
       _lightPeer = lightPeer,
       _darkPeer = darkPeer;

  double get darkMix => _mix ?? (dark ? 1.0 : 0.0);

  bool get usesLightInk => adaptiveInkLight ?? dark;

  static SingboardColors of(BuildContext context) {
    final scope = context.dependOnInheritedWidgetOfExactType<GlassScope>();
    final hasWallpaper = scope?.hasWallpaper ?? false;
    final inPopover = scope?.inPopover ?? false;
    final dark = Theme.of(context).brightness == Brightness.dark;
    final dm = scope?.darkMix ?? (dark ? 1.0 : 0.0);
    final effLight = inPopover ? dark : scope?.adaptiveInkLight;
    final effColor = inPopover ? scope?.modalInkColor : scope?.adaptiveInkColor;
    if (scope != null && dm > 0.001 && dm < 0.999) {
      final lightPeer = SingboardColors(
        false,
        wallpaper: hasWallpaper,
        adaptiveInkLight: inPopover ? false : scope.lightAdaptiveInkLight,
        adaptiveInkColor: inPopover
            ? scope.lightModalInkColor
            : scope.lightAdaptiveInkColor,
      );
      final darkPeer = SingboardColors(
        true,
        wallpaper: hasWallpaper,
        adaptiveInkLight: inPopover ? true : scope.darkAdaptiveInkLight,
        adaptiveInkColor: inPopover
            ? scope.darkModalInkColor
            : scope.darkAdaptiveInkColor,
      );
      return SingboardColors(
        dark,
        wallpaper: hasWallpaper,
        adaptiveInkLight: effLight,
        adaptiveInkColor: effColor,
        darkMix: dm,
        lightPeer: lightPeer,
        darkPeer: darkPeer,
      );
    }
    return SingboardColors(
      dark,
      wallpaper: hasWallpaper,
      adaptiveInkLight: effLight,
      adaptiveInkColor: effColor,
      darkMix: dm,
    );
  }

  Color _blend(Color Function(SingboardColors) pick, Color current) {
    final l = _lightPeer;
    final d = _darkPeer;
    final t = _mix;
    if (l != null && d != null && t != null) {
      return Color.lerp(pick(l), pick(d), t)!;
    }
    return current;
  }

  bool get _lightInkOnLightGlass => !dark && usesLightInk;

  Color get page => _blend(
    (c) => c.page,
    dark ? const Color(0xFF080B13) : const Color(0xFFF2F2F7),
  );
  Color get surface => _blend(
    (c) => c.surface,
    dark ? const Color(0xFF141824) : const Color(0xFFFFFFFF),
  );
  Color get primary => _blend(
    (c) => c.primary,
    dark ? const Color(0xFF0A84FF) : const Color(0xFF007AFF),
  );
  Color get selectionInk => _blend(
    (c) => c.selectionInk,
    _lightInkOnLightGlass
        ? const Color(0xFF9BD0FF)
        : (usesLightInk ? const Color(0xFF64B5FF) : const Color(0xFF0057BD)),
  );
  Color get primarySoft => _blend(
    (c) => c.primarySoft,
    _lightInkOnLightGlass
        ? const Color(0x3D0A84FF)
        : (dark ? const Color(0x380A84FF) : const Color(0x24007AFF)),
  );
  Color get selectionBorder => _blend(
    (c) => c.selectionBorder,
    _lightInkOnLightGlass
        ? const Color(0x997CC4FF)
        : (dark ? const Color(0x8558A6FF) : const Color(0x66007AFF)),
  );
  Color get secondary => _blend(
    (c) => c.secondary,
    dark ? const Color(0xFF5E5CE6) : const Color(0xFF5856D6),
  );
  Color get accent => _blend(
    (c) => c.accent,
    dark ? const Color(0xFFBF5AF2) : const Color(0xFFAF52DE),
  );
  Color get ink => _blend(
    (c) => c.ink,
    adaptiveInkColor ??
        (dark ? const Color(0xFFF3F5FA) : const Color(0xFF1C1C1E)),
  );
  Color get muted => _blend(
    (c) => c.muted,
    adaptiveInkColor != null
        ? adaptiveInkColor!.withValues(
            alpha: usesLightInk
                ? (dark ? 0.77 : 0.88)
                : (wallpaper ? 0.88 : 0.77),
          )
        : wallpaper
        ? (dark ? const Color(0xCCD8E0F0) : const Color(0xFF3E3E44))
        : (dark ? const Color(0xB8C8D2E6) : const Color(0xFF64646A)),
  );
  Color get success => _blend(
    (c) => c.success,
    dark ? const Color(0xFF30D158) : const Color(0xFF34C759),
  );
  Color get successInk => _blend(
    (c) => c.successInk,
    _lightInkOnLightGlass
        ? const Color(0xFF63F08B)
        : (usesLightInk ? const Color(0xFF30D158) : const Color(0xFF1B7A34)),
  );
  Color get successSoft => _blend(
    (c) => c.successSoft,
    _lightInkOnLightGlass
        ? const Color(0x3834C759)
        : (dark ? const Color(0x2E30D158) : const Color(0x2434C759)),
  );
  Color get warning => _blend(
    (c) => c.warning,
    dark ? const Color(0xFFFF9F0A) : const Color(0xFFFF9500),
  );
  Color get warningInk => _blend(
    (c) => c.warningInk,
    _lightInkOnLightGlass
        ? const Color(0xFFFFBE4D)
        : (usesLightInk ? const Color(0xFFFF9F0A) : const Color(0xFFA65C00)),
  );
  Color get warningSoft => _blend(
    (c) => c.warningSoft,
    _lightInkOnLightGlass
        ? const Color(0x38FF9F0A)
        : (dark ? const Color(0x2EFF9F0A) : const Color(0x24FF9500)),
  );
  Color get error => _blend(
    (c) => c.error,
    dark ? const Color(0xFFFF453A) : const Color(0xFFFF3B30),
  );
  Color get dangerInk => _blend(
    (c) => c.dangerInk,
    usesLightInk ? const Color(0xFFFF8F87) : const Color(0xFFB5150B),
  );
  Color get dangerSoft => _blend(
    (c) => c.dangerSoft,
    _lightInkOnLightGlass
        ? const Color(0x38FF453A)
        : (dark ? const Color(0x2EFF453A) : const Color(0x1FFF3B30)),
  );
  Color get tcp => _blend(
    (c) => c.tcp,
    usesLightInk ? const Color(0xFF64D2FF) : const Color(0xFF006A8E),
  );
  Color get tcpSoft => _blend(
    (c) => c.tcpSoft,
    dark ? const Color(0x2664D2FF) : const Color(0x1F007AFF),
  );
  Color get udp => _blend(
    (c) => c.udp,
    usesLightInk ? const Color(0xFFD38DF5) : const Color(0xFF8E2FBF),
  );
  Color get udpSoft => _blend(
    (c) => c.udpSoft,
    dark ? const Color(0x29BF5AF2) : const Color(0x1FAF52DE),
  );
  Color get rowError => _blend(
    (c) => c.rowError,
    dark ? const Color(0x1CFF453A) : const Color(0x14FF3B30),
  );
  Color get rowWarn => _blend(
    (c) => c.rowWarn,
    dark ? const Color(0x1CFF9F0A) : const Color(0x14FF9500),
  );
  Color get fill => _blend(
    (c) => c.fill,
    _lightInkOnLightGlass
        ? const Color(0x380C101C)
        : (dark ? const Color(0x2294A6C8) : const Color(0x1F767680)),
  );
  Color get fillStrong => _blend(
    (c) => c.fillStrong,
    _lightInkOnLightGlass
        ? const Color(0x520C101C)
        : (dark ? const Color(0x3894A6C8) : const Color(0x33767680)),
  );
  Color get hairline => _blend(
    (c) => c.hairline,
    usesLightInk ? const Color(0x24FFFFFF) : const Color(0x1F3C3C43),
  );
  Color get segmentTrack => _blend(
    (c) => c.segmentTrack,
    _lightInkOnLightGlass
        ? const Color(0x3D080B14)
        : (dark ? const Color(0x54060912) : const Color(0x0F3C3C43)),
  );
  Color get segmentThumb => _blend(
    (c) => c.segmentThumb,
    _lightInkOnLightGlass
        ? const Color(0x24FFFFFF)
        : (dark ? const Color(0x2EFFFFFF) : const Color(0xCCFFFFFF)),
  );
  Color get segmentThumbRim => _blend(
    (c) => c.segmentThumbRim,
    _lightInkOnLightGlass
        ? const Color(0x6EFFFFFF)
        : (dark ? const Color(0x48FFFFFF) : const Color(0xEBFFFFFF)),
  );
  Color get tile => _blend(
    (c) => c.tile,
    _lightInkOnLightGlass
        ? const Color(0x330C101C)
        : (dark ? const Color(0x4D1B2234) : const Color(0x38FFFFFF)),
  );
  Color get glassRgb => _blend(
    (c) => c.glassRgb,
    _lightInkOnLightGlass
        ? const Color(0xFF0E121C)
        : (dark ? const Color(0xFF0E111A) : const Color(0xFFFFFFFF)),
  );
  Color get floatingGlassRgb => _blend(
    (c) => c.floatingGlassRgb,
    _lightInkOnLightGlass
        ? const Color(0xFF101420)
        : (dark ? const Color(0xFF111521) : const Color(0xFFFFFFFF)),
  );
  Color get popoverGlassRgb => _blend(
    (c) => c.popoverGlassRgb,
    dark ? const Color(0xFF161B28) : const Color(0xFFFFFFFF),
  );
  Color get controlGlassRgb => _blend(
    (c) => c.controlGlassRgb,
    _lightInkOnLightGlass
        ? const Color(0xFF0C101A)
        : (dark ? const Color(0xFF0B0E18) : const Color(0xFFFFFFFF)),
  );
  Color get backdropVeil => _blend(
    (c) => c.backdropVeil,
    dark ? const Color(0x00000000) : const Color(0x17FFFFFF),
  );
  Color get chartInk => _blend(
    (c) => c.chartInk,
    adaptiveInkColor ??
        (dark ? const Color(0xFFF3F5FA) : const Color(0xFF1C1C1E)),
  );
  List<Color> get topologyColors => dark
      ? const [
          Color(0xFF5E5CE6),
          Color(0xFF64D2FF),
          Color(0xFFBF5AF2),
          Color(0xFFFF375F),
        ]
      : const [
          Color(0xFF5856D6),
          Color(0xFF32ADE6),
          Color(0xFFAF52DE),
          Color(0xFFFF2D55),
        ];
}

class GlassScope extends InheritedWidget {
  final double tint;
  final double darkMix;
  final String? wallpaperPath;
  final int wallpaperRevision;
  final bool contrastingBackdrop;
  final bool busyBackdrop;
  final bool? adaptiveInkLight;
  final Color? adaptiveInkColor;
  final bool? lightAdaptiveInkLight;
  final bool? darkAdaptiveInkLight;
  final Color? lightAdaptiveInkColor;
  final Color? darkAdaptiveInkColor;
  final Color? modalInkColor;
  final Color? lightModalInkColor;
  final Color? darkModalInkColor;
  final bool? backdropToneLight;
  final bool? headerToneLight;
  final Color? navBackdropRgb;
  final ui.Image? sourceWallpaper;
  final ui.Image? lightTonedWallpaper;
  final ui.Image? darkTonedWallpaper;
  final ui.Image? blurredWallpaper;
  final ui.Image? prevBlurredWallpaper;
  final bool inPopover;

  const GlassScope({
    super.key,
    required this.tint,
    this.darkMix = 0.0,
    required this.wallpaperPath,
    required this.wallpaperRevision,
    this.contrastingBackdrop = false,
    this.busyBackdrop = false,
    this.adaptiveInkLight,
    this.adaptiveInkColor,
    this.lightAdaptiveInkLight,
    this.darkAdaptiveInkLight,
    this.lightAdaptiveInkColor,
    this.darkAdaptiveInkColor,
    this.modalInkColor,
    this.lightModalInkColor,
    this.darkModalInkColor,
    this.backdropToneLight,
    this.headerToneLight,
    this.navBackdropRgb,
    this.sourceWallpaper,
    this.lightTonedWallpaper,
    this.darkTonedWallpaper,
    this.blurredWallpaper,
    this.prevBlurredWallpaper,
    this.inPopover = false,
    required super.child,
  });

  bool get hasWallpaper => wallpaperPath != null && wallpaperPath!.isNotEmpty;
  DecorationImage? get grain => tint < .65 ? null : const DecorationImage(
    image: AssetImage('assets/glass_grain.png'),
    fit: BoxFit.none,
    alignment: Alignment.topLeft,
    repeat: ImageRepeat.repeat,
    filterQuality: FilterQuality.low,
  );
  double alpha(double raw, double floor) {
    final t = tint.clamp(0.0, 1.0);
    return contrastingBackdrop ? math.min(raw + 0.04 * t, math.max(floor, 0.84)) : raw;
  }
  bool get _lightSmoked =>
      !inPopover && (lightAdaptiveInkLight ?? adaptiveInkLight) == true;
  double cardAlpha(bool dark) {
    final t = tint.clamp(0.0, 1.0);
    final lightBase = _lightSmoked
        ? 0.15 + 0.22 * t + 0.35 * t * t + (busyBackdrop ? 0.05 * (1.0 - 0.5 * t) : 0.0)
        : 0.05 + 0.16 * t + 0.59 * t * t;
    final lightA = alpha(lightBase, 0.84);
    final darkA = alpha(0.14 + 0.22 * t + 0.46 * t * t, 0.84);
    return lightA + (darkA - lightA) * darkMix.clamp(0.0, 1.0);
  }
  double floatingAlpha(bool dark) {
    final t = tint.clamp(0.0, 1.0);
    final lightBase = _lightSmoked
        ? 0.13 + 0.20 * t + 0.37 * t * t + (busyBackdrop ? 0.04 * (1.0 - 0.5 * t) : 0.0)
        : 0.04 + 0.14 * t + 0.60 * t * t;
    final lightA = alpha(lightBase, 0.82);
    final darkA = alpha(0.12 + 0.20 * t + 0.48 * t * t, 0.82);
    return lightA + (darkA - lightA) * darkMix.clamp(0.0, 1.0);
  }
  double popoverAlpha(bool dark) {
    final t = tint.clamp(0.0, 1.0);
    final lightA = math.max(0.26 + 0.24 * t + 0.34 * t * t, 0.58);
    final darkA = math.max(0.34 + 0.24 * t + 0.30 * t * t, 0.62);
    return lightA + (darkA - lightA) * darkMix.clamp(0.0, 1.0);
  }
  double controlAlphaFor(bool dark) {
    final t = tint.clamp(0.0, 1.0);
    final lightBase = _lightSmoked
        ? 0.16 + 0.20 * t + 0.36 * t * t + (busyBackdrop ? 0.04 * (1.0 - 0.5 * t) : 0.0)
        : 0.07 + 0.16 * t + 0.53 * t * t;
    final lightA = alpha(lightBase, 0.80);
    final darkA = alpha(0.14 + 0.20 * t + 0.46 * t * t, 0.82);
    return lightA + (darkA - lightA) * darkMix.clamp(0.0, 1.0);
  }
  double get controlAlpha {
    final t = tint.clamp(0.0, 1.0);
    return alpha(0.07 + 0.16 * t + 0.53 * t * t, 0.80);
  }

  Color backdropInk(SingboardColors c) => c.ink;

  Color backdropHeaderInk(SingboardColors c) => c.ink;

  Color backdropMuted(SingboardColors c) => c.muted;

  List<Shadow>? backdropShadows() {
    if (!hasWallpaper) return null;
    if (adaptiveInkLight == true || darkMix >= 0.5) {
      return const [
        Shadow(color: Color(0x7D000000), offset: Offset(0, 1), blurRadius: 6),
      ];
    }
    return null;
  }

  ({Color bg, Color border}) _ensurePillContrast(
    Color ink,
    bool lightInk,
    Color surfaceRgb,
    double h,
    double s,
    Color bg,
    Color border,
  ) {
    double ratio(Color bgColor) {
      final l1 = ink.computeLuminance();
      final l2 = bgColor.computeLuminance();
      final hi = math.max(l1, l2);
      final lo = math.min(l1, l2);
      return (hi + 0.05) / (lo + 0.05);
    }

    if (ratio(Color.alphaBlend(bg, surfaceRgb)) >= 7.0) {
      return (bg: bg, border: border);
    }
    final tintS = s < 0.08 ? 0.0 : math.min(s * 0.28, 0.18);
    final target = HSLColor.fromAHSL(
      1.0,
      h,
      tintS,
      lightInk ? 0.10 : 0.96,
    ).toColor();
    var lo = 0.0;
    var hi = 1.0;
    for (var i = 0; i < 10; i++) {
      final mid = (lo + hi) * 0.5;
      final blended = Color.alphaBlend(target.withValues(alpha: mid), surfaceRgb);
      if (ratio(blended) >= 7.0) {
        hi = mid;
      } else {
        lo = mid;
      }
    }
    final a = hi.clamp(0.45, 0.94);
    return (
      bg: target.withValues(alpha: a),
      border: Colors.white.withValues(
        alpha: lightInk ? (0.30 + 0.14 * a) : (0.45 + 0.30 * a),
      ),
    );
  }

  ({Color bg, Color border, Color ink}) navSelectionStyle(
    SingboardColors c, {
    required double barAlpha,
  }) {
    if (!c.dark && c.usesLightInk) {
      return (
        bg: const Color(0x24FFFFFF),
        border: const Color(0x66FFFFFF),
        ink: c.ink,
      );
    }
    final fallback = c.dark
        ? const Color(0xFF0E1626)
        : const Color(0xFFE7F0FA);
    final backdrop = hasWallpaper ? (navBackdropRgb ?? fallback) : fallback;
    final surface = c.floatingGlassRgb.withValues(alpha: barAlpha.clamp(0.0, 1.0));
    final surfaceRgb = Color.alphaBlend(surface, backdrop);
    final luma = surfaceRgb.computeLuminance();
    final hsl = HSLColor.fromColor(surfaceRgb);
    final h = hsl.hue;
    final s = hsl.saturation;
    final tintS = s < 0.08 ? 0.0 : math.min(s * 0.30, 0.18);

    Color bg;
    Color border;
    if (!c.dark) {
      if (luma >= 0.68) {
        final base = HSLColor.fromAHSL(
          1.0,
          h,
          math.min(s * 0.42, 0.22),
          0.24,
        ).toColor();
        final a = 0.11 + 0.05 * ((luma - 0.68) / 0.32).clamp(0.0, 1.0);
        bg = base.withValues(alpha: a);
        border = base.withValues(alpha: (a * 1.45).clamp(0.0, 1.0));
      } else {
        final base = HSLColor.fromAHSL(1.0, h, tintS, 0.96).toColor();
        final darkness = ((0.68 - luma) / 0.68).clamp(0.0, 1.0);
        final a = 0.56 + 0.26 * darkness;
        bg = base.withValues(alpha: a);
        border = Colors.white.withValues(alpha: 0.42 + 0.30 * darkness);
      }
    } else if (luma < 0.42) {
      final base = HSLColor.fromAHSL(
        1.0,
        h,
        math.min(s * 0.35, 0.20),
        0.88,
      ).toColor();
      final a = 0.18 + 0.10 * (1.0 - (luma / 0.42).clamp(0.0, 1.0));
      bg = base.withValues(alpha: a);
      border = base.withValues(alpha: math.min(a + 0.12, 0.42));
    } else {
      final base = HSLColor.fromAHSL(1.0, h, tintS, 0.12).toColor();
      final lightness = ((luma - 0.42) / 0.58).clamp(0.0, 1.0);
      final a = 0.66 + 0.20 * lightness;
      bg = base.withValues(alpha: a);
      border = Colors.white.withValues(alpha: 0.26 + 0.12 * lightness);
    }

    final ink = c.ink;
    final safe = _ensurePillContrast(
      ink,
      c.dark,
      surfaceRgb,
      h,
      s,
      bg,
      border,
    );
    return (bg: safe.bg, border: safe.border, ink: ink);
  }

  ({Color bg, Color border, Color ink}) bottomNavSelectionStyle(
    SingboardColors c, {
    required double barAlpha,
  }) {
    if (!c.dark && c.usesLightInk) {
      return (
        bg: Colors.white.withValues(alpha: 0.16),
        border: Colors.white.withValues(alpha: 0.38),
        ink: const Color(0xFF82C4FF),
      );
    }
    final fallback = c.dark
        ? const Color(0xFF0E1626)
        : const Color(0xFFE7F0FA);
    final backdrop = hasWallpaper ? (navBackdropRgb ?? fallback) : fallback;
    final surface = c.floatingGlassRgb.withValues(alpha: barAlpha.clamp(0.0, 1.0));
    final surfaceRgb = Color.alphaBlend(surface, backdrop);
    final luma = surfaceRgb.computeLuminance();
    final hsl = HSLColor.fromColor(surfaceRgb);
    final h = hsl.hue;
    final s = hsl.saturation;

    if (c.dark) {
      final tintS = s < 0.08 ? 0.0 : math.min(s * 0.28, 0.16);
      final base = HSLColor.fromAHSL(1.0, h, tintS, 0.92).toColor();
      final bgAlpha = luma < 0.35 ? 0.14 : 0.20;
      return (
        bg: base.withValues(alpha: bgAlpha),
        border: Colors.white.withValues(alpha: 0.24),
        ink: const Color(0xFF3A9DFF),
      );
    }

    if (luma >= 0.52) {
      final base = HSLColor.fromAHSL(
        1.0,
        h,
        math.min(s * 0.35, 0.16),
        0.18,
      ).toColor();
      final a = 0.075 + 0.03 * ((luma - 0.52) / 0.48).clamp(0.0, 1.0);
      final accent = const Color(0xFF007AFF);
      final l1 = accent.computeLuminance();
      final l2 = Color.alphaBlend(base.withValues(alpha: a), surfaceRgb).computeLuminance();
      final ratio = (math.max(l1, l2) + 0.05) / (math.min(l1, l2) + 0.05);
      return (
        bg: base.withValues(alpha: a),
        border: Colors.white.withValues(alpha: 0.72),
        ink: ratio >= 3.2 ? accent : const Color(0xFF0057BD),
      );
    }

    final darkness = ((0.52 - luma) / 0.52).clamp(0.0, 1.0);
    final a = 0.34 + 0.16 * darkness;
    return (
      bg: Colors.white.withValues(alpha: a),
      border: Colors.white.withValues(alpha: 0.62 + 0.18 * darkness),
      ink: const Color(0xFF005EC9),
    );
  }

  Color adaptivePillBg(SingboardColors c, {Color? tintOverlay}) {
    final t = tint.clamp(0.0, 1.0);
    final smoked = !c.dark && c.usesLightInk;
    final base = Color.lerp(
      c.fill,
      (c.dark
              ? const Color(0xFF111521)
              : smoked
              ? const Color(0xFF101420)
              : Colors.white)
          .withValues(alpha: smoked ? (busyBackdrop ? 0.28 : 0.24) : 0.24),
      1.0 - t,
    )!;
    return tintOverlay == null ? base : Color.alphaBlend(tintOverlay, base);
  }

  Color adaptivePillBorder(SingboardColors c, {Color? accent}) {
    if (accent != null) {
      return accent.withValues(alpha: c.dark ? 0.45 : 0.36);
    }
    final t = tint.clamp(0.0, 1.0);
    if (hasWallpaper) {
      return Color.lerp(
        c.hairline,
        Colors.white.withValues(alpha: c.dark ? 0.20 : 0.55),
        1.0 - t,
      )!;
    }
    return c.dark ? const Color(0x28FFFFFF) : const Color(0x18000000);
  }

  ({Color bg, Color border, Color ink}) adaptiveSelectionChip(
    SingboardColors c,
  ) {
    if (!c.dark && c.usesLightInk) {
      return (
        bg: const Color(0x24FFFFFF),
        border: const Color(0x66FFFFFF),
        ink: c.ink,
      );
    }
    final fallback = c.dark ? const Color(0xFF0E1626) : const Color(0xFFE7F0FA);
    final backdrop = hasWallpaper ? (navBackdropRgb ?? fallback) : fallback;
    final t = tint.clamp(0.0, 1.0);
    final cardAlpha = (0.12 + 0.24 * t + 0.38 * t * t).clamp(0.0, 1.0);
    final surface = c.glassRgb.withValues(alpha: cardAlpha);
    final surfaceRgb = Color.alphaBlend(surface, backdrop);
    final luma = surfaceRgb.computeLuminance();
    final hsl = HSLColor.fromColor(surfaceRgb);
    final h = hsl.hue;
    final s = hsl.saturation;
    final tintS = s < 0.08 ? 0.0 : math.min(s * 0.36, 0.24);

    Color bg;
    Color border;
    if (!c.dark) {
      if (luma >= 0.22) {
        final base = HSLColor.fromAHSL(1.0, h, math.min(s * 0.50, 0.30), 0.22).toColor();
        final a = 0.16 + 0.08 * ((luma - 0.22) / 0.78).clamp(0.0, 1.0);
        bg = base.withValues(alpha: a);
        border = base.withValues(alpha: math.min(a * 1.7, 0.44));
      } else {
        final base = HSLColor.fromAHSL(1.0, h, tintS, 0.92).toColor();
        final darkness = ((0.22 - luma) / 0.22).clamp(0.0, 1.0);
        final a = 0.34 + 0.18 * darkness;
        bg = base.withValues(alpha: a);
        border = Colors.white.withValues(alpha: 0.42 + 0.22 * darkness);
      }
    } else if (luma < 0.42) {
      final base = HSLColor.fromAHSL(1.0, h, math.min(s * 0.40, 0.24), 0.88).toColor();
      final a = 0.17 + 0.08 * (1.0 - (luma / 0.42).clamp(0.0, 1.0));
      bg = base.withValues(alpha: a);
      border = base.withValues(alpha: math.min(a + 0.14, 0.44));
    } else {
      final base = HSLColor.fromAHSL(1.0, h, tintS, 0.12).toColor();
      final lightness = ((luma - 0.42) / 0.58).clamp(0.0, 1.0);
      final a = 0.56 + 0.20 * lightness;
      bg = base.withValues(alpha: a);
      border = Colors.white.withValues(alpha: 0.28 + 0.14 * lightness);
    }

    final ink = c.ink;
    final safe = _ensurePillContrast(
      ink,
      c.dark,
      surfaceRgb,
      h,
      s,
      bg,
      border,
    );
    return (bg: safe.bg, border: safe.border, ink: ink);
  }

  static GlassScope of(BuildContext context) =>
      context.dependOnInheritedWidgetOfExactType<GlassScope>() ??
      const GlassScope(
        tint: 0.25,
        wallpaperPath: null,
        wallpaperRevision: 0,
        child: SizedBox.shrink(),
      );

  @override
  bool updateShouldNotify(GlassScope old) =>
      tint != old.tint ||
      (darkMix - old.darkMix).abs() > 0.001 ||
      contrastingBackdrop != old.contrastingBackdrop ||
      busyBackdrop != old.busyBackdrop ||
      adaptiveInkLight != old.adaptiveInkLight ||
      adaptiveInkColor != old.adaptiveInkColor ||
      lightAdaptiveInkLight != old.lightAdaptiveInkLight ||
      darkAdaptiveInkLight != old.darkAdaptiveInkLight ||
      lightAdaptiveInkColor != old.lightAdaptiveInkColor ||
      darkAdaptiveInkColor != old.darkAdaptiveInkColor ||
      modalInkColor != old.modalInkColor ||
      lightModalInkColor != old.lightModalInkColor ||
      darkModalInkColor != old.darkModalInkColor ||
      backdropToneLight != old.backdropToneLight ||
      headerToneLight != old.headerToneLight ||
      navBackdropRgb != old.navBackdropRgb ||
      wallpaperPath != old.wallpaperPath ||
      wallpaperRevision != old.wallpaperRevision ||
      !identical(sourceWallpaper, old.sourceWallpaper) ||
      !identical(lightTonedWallpaper, old.lightTonedWallpaper) ||
      !identical(darkTonedWallpaper, old.darkTonedWallpaper) ||
      !identical(blurredWallpaper, old.blurredWallpaper) ||
      !identical(prevBlurredWallpaper, old.prevBlurredWallpaper) ||
      inPopover != old.inPopover;
}

class _DefaultAuroraPainter extends CustomPainter {
  final double darkMix;
  final double scale;
  const _DefaultAuroraPainter(this.darkMix, {this.scale = 1.0});

  @override
  void paint(Canvas canvas, Size size) {
    final dm = darkMix.clamp(0.0, 1.0);
    final rect = Offset.zero & size;
    const lightBases = [Color(0xFFE7F0FD), Color(0xFFEEEDFC), Color(0xFFE6F5FA), Color(0xFFF3EDF9)];
    const darkBases = [Color(0xFF050812), Color(0xFF0A0B18), Color(0xFF060D16), Color(0xFF0D0917)];
    final baseColors = [
      for (var i = 0; i < 4; i++) Color.lerp(lightBases[i], darkBases[i], dm)!,
    ];
    canvas.drawRect(
      rect,
      Paint()
        ..shader = ui.Gradient.linear(
          Offset.zero,
          Offset(size.width, size.height),
          [baseColors[0], baseColors[1], baseColors[3]],
          const [0.0, 0.5, 1.0],
        ),
    );
    canvas.drawRect(
      rect,
      Paint()
        ..shader = ui.Gradient.linear(
          Offset(size.width, 0),
          Offset(0, size.height),
          [baseColors[1].withValues(alpha: .45), baseColors[2].withValues(alpha: .55)],
        ),
    );
    const lightBlooms = [
      (Offset(.13, .16), .62, Color(0x854DA6FF)),
      (Offset(.86, .18), .58, Color(0x6E8578FF)),
      (Offset(.22, .88), .66, Color(0x663BD0EE)),
      (Offset(.80, .78), .56, Color(0x54EB8EDC)),
    ];
    const darkBlooms = [
      (Offset(.12, .16), .66, Color(0x941282FF)),
      (Offset(.86, .18), .60, Color(0x7A7656FF)),
      (Offset(.20, .88), .66, Color(0x6B10C6E4)),
      (Offset(.82, .80), .56, Color(0x61C248EE)),
    ];
    final maxDim = math.max(size.width, size.height);
    for (var i = 0; i < 4; i++) {
      final lb = lightBlooms[i];
      final db = darkBlooms[i];
      final center = Offset.lerp(lb.$1, db.$1, dm)!;
      final radius = lb.$2 + (db.$2 - lb.$2) * dm;
      final color = Color.lerp(lb.$3, db.$3, dm)!;
      final pos = Offset(size.width * center.dx, size.height * center.dy);
      final r = maxDim * radius;
      canvas.drawCircle(
        pos,
        r,
        Paint()
          ..shader = ui.Gradient.radial(
            pos,
            r,
            [color, color.withValues(alpha: 0)],
          ),
      );
    }
    final ribbon = Path()
      ..moveTo(0, size.height * .62)
      ..cubicTo(
        size.width * .28,
        size.height * .43,
        size.width * .68,
        size.height * .66,
        size.width,
        size.height * .36,
      );
    canvas.drawPath(
      ribbon,
      Paint()
        ..style = PaintingStyle.stroke
        ..strokeWidth = size.height * .16
        ..maskFilter = MaskFilter.blur(BlurStyle.normal, 40 * scale)
        ..color = Color.lerp(
          const Color(0x78FFFFFF),
          const Color(0x477ED0FF),
          dm,
        )!,
    );
    final ribbon2 = Path()
      ..moveTo(0, size.height * .26)
      ..cubicTo(
        size.width * .36,
        size.height * .34,
        size.width * .64,
        size.height * .16,
        size.width,
        size.height * .28,
      );
    canvas.drawPath(
      ribbon2,
      Paint()
        ..style = PaintingStyle.stroke
        ..strokeWidth = size.height * .11
        ..maskFilter = MaskFilter.blur(BlurStyle.normal, 32 * scale)
        ..color = Color.lerp(
          const Color(0x4DA8D8FF),
          const Color(0x339070FF),
          dm,
        )!,
    );
  }

  @override
  bool shouldRepaint(_DefaultAuroraPainter old) =>
      (old.darkMix - darkMix).abs() > 0.002 || old.scale != scale;
}

class _GlassBackdropHost extends InheritedWidget {
  const _GlassBackdropHost({required super.child});

  @override
  bool updateShouldNotify(_GlassBackdropHost old) => false;
}

class GlassBackdrop extends StatelessWidget {
  final Widget child;
  const GlassBackdrop({super.key, required this.child});

  @override
  Widget build(BuildContext context) {
    if (context.dependOnInheritedWidgetOfExactType<_GlassBackdropHost>() != null) {
      return child;
    }
    final c = SingboardColors.of(context);
    final scope = GlassScope.of(context);
    final source = scope.sourceWallpaper;
    final dm = scope.darkMix;
    final toned = dm <= 0.001
        ? scope.lightTonedWallpaper
        : (dm >= 0.999 ? scope.darkTonedWallpaper : null);
    final bothToned =
        scope.lightTonedWallpaper != null && scope.darkTonedWallpaper != null;
    Widget defaultBackdrop() {
      if (toned != null) {
        return RawImage(
          image: toned,
          fit: BoxFit.cover,
          filterQuality: FilterQuality.medium,
        );
      }
      if (bothToned) {
        return Stack(
          fit: StackFit.expand,
          children: [
            RawImage(
              image: scope.lightTonedWallpaper,
              fit: BoxFit.cover,
              filterQuality: FilterQuality.medium,
            ),
            Opacity(
              opacity: dm.clamp(0.0, 1.0),
              child: RawImage(
                image: scope.darkTonedWallpaper,
                fit: BoxFit.cover,
                filterQuality: FilterQuality.medium,
              ),
            ),
          ],
        );
      }
      return CustomPaint(
        painter: _DefaultAuroraPainter(dm),
        isComplex: true,
        willChange: false,
      );
    }
    return _GlassBackdropHost(
      child: Stack(
        fit: StackFit.expand,
        children: [
          RepaintBoundary(
            child: scope.hasWallpaper
                ? Stack(
                    fit: StackFit.expand,
                    children: [
                      ColoredBox(color: c.page),
                      if (toned != null)
                        RawImage(
                          image: toned,
                          fit: BoxFit.cover,
                          filterQuality: FilterQuality.medium,
                        )
                      else if (bothToned)
                        Stack(
                          fit: StackFit.expand,
                          children: [
                            RawImage(
                              image: scope.lightTonedWallpaper,
                              fit: BoxFit.cover,
                              filterQuality: FilterQuality.medium,
                            ),
                            Opacity(
                              opacity: dm.clamp(0.0, 1.0),
                              child: RawImage(
                                image: scope.darkTonedWallpaper,
                                fit: BoxFit.cover,
                                filterQuality: FilterQuality.medium,
                              ),
                            ),
                          ],
                        )
                      else
                        _BackdropToneFilter(
                          darkMix: dm,
                          child: Image.file(
                            File(scope.wallpaperPath!),
                            key: ValueKey(
                              '${scope.wallpaperPath}:${scope.wallpaperRevision}',
                            ),
                            fit: BoxFit.cover,
                            gaplessPlayback: true,
                            frameBuilder: (_, img, frame, sync) {
                              if (sync || frame != null) return img;
                              if (source != null) {
                                return RawImage(
                                  image: source,
                                  fit: BoxFit.cover,
                                  filterQuality: FilterQuality.medium,
                                );
                              }
                              return const SizedBox.shrink();
                            },
                            errorBuilder: (_, __, ___) => CustomPaint(
                              painter: _DefaultAuroraPainter(dm),
                              isComplex: true,
                              willChange: false,
                            ),
                          ),
                        ),
                    ],
                  )
                : defaultBackdrop(),
          ),
          child,
        ],
      ),
    );
  }
}

class GlassControl extends StatelessWidget {
  final Widget child;
  final double radius;
  final Color? tint;
  final Color? borderColor;
  final bool bordered;

  const GlassControl({
    super.key,
    required this.child,
    this.radius = 10,
    this.tint,
    this.borderColor,
    this.bordered = true,
  });

  @override
  Widget build(BuildContext context) {
    final c = SingboardColors.of(context);
    final scope = GlassScope.of(context);
    final fill = tint ?? c.fill;
    final darkControl = c.dark;
    final edge = bordered
        ? Border.all(
            color: borderColor ??
                (darkControl
                    ? Colors.white.withValues(alpha: .16)
                    : c.usesLightInk
                    ? Colors.white.withValues(alpha: .28)
                    : Colors.black.withValues(alpha: .08)),
            width: borderColor != null ? 0.85 : 0.65,
          )
        : null;
    if (!scope.hasWallpaper || scope.inPopover) {
      return DecoratedBox(
        decoration: BoxDecoration(
          color: tint ?? (darkControl ? const Color(0x4805070E) : c.fill),
          borderRadius: BorderRadius.circular(radius),
          border: edge,
        ),
        child: child,
      );
    }
    final box = DecoratedBox(
      decoration: BoxDecoration(
        color: Color.alphaBlend(
          tint ??
              (darkControl
                  ? const Color(0x4805070E)
                  : c.usesLightInk
                  ? const Color(0x2C080B14)
                  : fill),
          c.controlGlassRgb.withValues(alpha: scope.controlAlphaFor(darkControl)),
        ),
        borderRadius: BorderRadius.circular(radius),
        border: edge,
      ),
      child: child,
    );
    final wallpaper = scope.blurredWallpaper;
    if (wallpaper != null) {
      return _WallpaperGlass(
        image: wallpaper,
        radius: radius,
        tint: scope.tint,
        refract: false,
        child: box,
      );
    }
    return box;
  }
}

class GlassCard extends StatelessWidget {
  final Widget child;
  final EdgeInsetsGeometry padding;
  final double radius;
  final bool floating, popover;
  final Color? tintColor;
  final Color? borderColor;

  const GlassCard({
    super.key,
    required this.child,
    this.padding = const EdgeInsets.all(16),
    this.radius = 18,
    this.floating = false,
    this.popover = false,
    this.tintColor,
    this.borderColor,
  });

  @override
  Widget build(BuildContext context) {
    final c = SingboardColors.of(context);
    final scope = GlassScope.of(context);
    final t = scope.tint.clamp(0.0, 1.0);
    final lens = _glassLensStrength(t);
    final useBackdrop = scope.hasWallpaper || popover || floating;
    final darkSurface = c.dark;
    final alpha = popover
        ? scope.popoverAlpha(darkSurface)
        : floating
        ? scope.floatingAlpha(c.dark)
        : scope.cardAlpha(c.dark);
    final blur = useBackdrop
        ? (popover
              ? math.max(_glassFloatingBlurSigma(t), 12.0)
              : floating
              ? _glassFloatingBlurSigma(t)
              : _glassBlurSigma(t))
        : 0.0;
    final glassBase = popover
        ? c.popoverGlassRgb
        : floating
        ? c.floatingGlassRgb
        : c.glassRgb;
    final bg = tintColor ?? glassBase.withValues(alpha: alpha);
    final shape = BorderRadius.circular(radius);
    final rimPainter = _GlassRimPainter(
      radius: radius,
      dark: darkSurface,
      darkMix: scope.darkMix,
      specular: lens,
      borderColor: borderColor,
    );
    if (!popover && (scope.hasWallpaper || scope.blurredWallpaper != null)) {
      final wallpaper = scope.blurredWallpaper;
      final cardBox = CustomPaint(
        foregroundPainter: rimPainter,
        child: ClipRRect(
          borderRadius: shape,
          child: Container(
            decoration: BoxDecoration(
              color: wallpaper == null
                  ? (tintColor ??
                        glassBase.withValues(alpha: scope.alpha(alpha, 0.72)))
                  : bg,
              image: scope.grain,
              borderRadius: shape,
            ),
            child: Padding(padding: padding, child: child),
          ),
        ),
      );
      return DecoratedBox(
        decoration: BoxDecoration(
          borderRadius: shape,
          boxShadow: c.dark
              ? [
                  BoxShadow(
                    color: Colors.black.withValues(alpha: .46),
                    blurRadius: 20,
                    spreadRadius: -6,
                    offset: const Offset(0, 7),
                  ),
                ]
              : [
                  BoxShadow(
                    color: Colors.black.withValues(alpha: .10),
                    blurRadius: 16,
                    offset: const Offset(0, 4),
                  ),
                ],
        ),
        child: wallpaper != null
            ? _WallpaperGlass(
                image: wallpaper,
                prevImage: scope.prevBlurredWallpaper,
                radius: radius,
                tint: t,
                child: cardBox,
              )
            : cardBox,
      );
    }
    if (!useBackdrop) {
      return RepaintBoundary(
        child: DecoratedBox(
          decoration: BoxDecoration(
            borderRadius: shape,
            boxShadow: [
              BoxShadow(
                color: Colors.black.withValues(alpha: c.dark ? .30 : .08),
                blurRadius: 16,
                offset: const Offset(0, 4),
              ),
            ],
          ),
          child: CustomPaint(
            foregroundPainter: rimPainter,
            child: ClipRRect(
              borderRadius: shape,
              child: Container(
                decoration: BoxDecoration(
                  color: bg,
                  image: scope.grain,
                  borderRadius: shape,
                ),
                child: Padding(padding: padding, child: child),
              ),
            ),
          ),
        ),
      );
    }
    final innerChild = popover
        ? GlassScope(
            tint: scope.tint,
            darkMix: scope.darkMix,
            wallpaperPath: scope.wallpaperPath,
            wallpaperRevision: scope.wallpaperRevision,
            contrastingBackdrop: scope.contrastingBackdrop,
            busyBackdrop: scope.busyBackdrop,
            adaptiveInkLight: scope.adaptiveInkLight,
            adaptiveInkColor: scope.adaptiveInkColor,
            lightAdaptiveInkLight: scope.lightAdaptiveInkLight,
            darkAdaptiveInkLight: scope.darkAdaptiveInkLight,
            lightAdaptiveInkColor: scope.lightAdaptiveInkColor,
            darkAdaptiveInkColor: scope.darkAdaptiveInkColor,
            modalInkColor: scope.modalInkColor,
            lightModalInkColor: scope.lightModalInkColor,
            darkModalInkColor: scope.darkModalInkColor,
            backdropToneLight: scope.backdropToneLight,
            headerToneLight: scope.headerToneLight,
            navBackdropRgb: scope.navBackdropRgb,
            sourceWallpaper: scope.sourceWallpaper,
            lightTonedWallpaper: scope.lightTonedWallpaper,
            darkTonedWallpaper: scope.darkTonedWallpaper,
            blurredWallpaper: scope.blurredWallpaper,
            prevBlurredWallpaper: scope.prevBlurredWallpaper,
            inPopover: true,
            child: Builder(
              builder: (popoverContext) => DefaultTextStyle.merge(
                style: TextStyle(
                  color: SingboardColors.of(popoverContext).ink,
                  shadows: const [],
                ),
                child: child,
              ),
            ),
          )
        : child;
    final box = CustomPaint(
      foregroundPainter: rimPainter,
      child: Container(
        decoration: BoxDecoration(
          color: bg,
          image: scope.grain,
          borderRadius: shape,
        ),
        child: Padding(padding: padding, child: innerChild),
      ),
    );
    final clipped = ClipRRect(
      borderRadius: shape,
      child: blur > 0
          ? _GlassFilter(
              blur: blur,
              radius: radius,
              rim: popover ? 20 : 22,
              amount: popover ? 12 : 13,
              spread: 0.055,
              child: box,
            )
          : box,
    );
    if (t >= 0.7) {
      return RepaintBoundary(
        child: DecoratedBox(
          decoration: BoxDecoration(
            borderRadius: shape,
            boxShadow: popover
                ? [
                    BoxShadow(
                      color: (c.dark ? Colors.black : const Color(0xFF0F172A))
                          .withValues(alpha: c.dark ? .52 : .20),
                      blurRadius: 32,
                      offset: const Offset(0, 12),
                    ),
                    BoxShadow(
                      color: (c.dark ? Colors.black : const Color(0xFF0F172A))
                          .withValues(alpha: c.dark ? .32 : .10),
                      blurRadius: 10,
                      offset: const Offset(0, 3),
                    ),
                  ]
                : [
                    BoxShadow(
                      color: Colors.black.withValues(alpha: c.dark ? .34 : .10),
                      blurRadius: 18,
                      offset: const Offset(0, 4),
                    ),
                  ],
          ),
          child: clipped,
        ),
      );
    }
    return RepaintBoundary(
      child: CustomPaint(
        painter: _GlassCardShadow(radius, darkSurface, elevated: popover),
        child: clipped,
      ),
    );
  }
}

class _GlassRimPainter extends CustomPainter {
  const _GlassRimPainter({
    required this.radius,
    required this.dark,
    this.darkMix,
    required this.specular,
    this.borderColor,
    this.lightShift = 0.0,
  });

  final double radius;
  final bool dark;
  final double? darkMix;
  final double specular;
  final Color? borderColor;
  final double lightShift;

  @override
  void paint(Canvas canvas, Size size) {
    if (size.isEmpty) return;
    const strokeWidth = 0.85;
    final clampedR = math.min(radius, math.min(size.width, size.height) * 0.5);
    final spec = specular.clamp(0.0, 1.0);
    final shift = lightShift.clamp(-1.0, 1.0);
    final dm = (darkMix ?? (dark ? 1.0 : 0.0)).clamp(0.0, 1.0);
    final rect = Offset.zero & size;
    final outer = RRect.fromRectAndRadius(
      rect.deflate(strokeWidth * 0.5),
      Radius.circular(math.max(0.0, clampedR - strokeWidth * 0.5)),
    );
    if (borderColor != null) {
      canvas.drawRRect(
        outer,
        Paint()
          ..style = PaintingStyle.stroke
          ..strokeWidth = strokeWidth
          ..color = borderColor!,
      );
    }
    double mix(double a, double b) => a + (b - a) * dm;
    final specScale = borderColor != null ? 0.50 : 1.0;
    final keyA =
        (mix(0.32 + 0.16 * spec, 0.34 + 0.22 * spec) * specScale).clamp(0.0, 1.0);
    final midA =
        (mix(0.07 + 0.05 * spec, 0.06 + 0.04 * spec) * specScale).clamp(0.0, 1.0);
    final lowA =
        (mix(0.04 + 0.03 * spec, 0.03 + 0.02 * spec) * specScale).clamp(0.0, 1.0);
    final bounceA =
        (mix(0.14 + 0.10 * spec, 0.15 + 0.12 * spec) * specScale).clamp(0.0, 1.0);
    final specColor = Color.lerp(Colors.white, const Color(0xFFEAF3FF), dm)!;
    final rimPaint = Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = strokeWidth
      ..shader = LinearGradient(
        begin: Alignment(-1.0 + shift * 0.25, -1.0),
        end: Alignment(1.0 + shift * 0.25, 1.0),
        stops: const [0.0, 0.34, 0.68, 1.0],
        colors: [
          specColor.withValues(alpha: keyA),
          specColor.withValues(alpha: midA),
          specColor.withValues(alpha: lowA),
          specColor.withValues(alpha: bounceA),
        ],
      ).createShader(rect);
    canvas.drawRRect(outer, rimPaint);
  }

  @override
  bool shouldRepaint(_GlassRimPainter old) =>
      old.radius != radius ||
      old.dark != dark ||
      ((old.darkMix ?? (old.dark ? 1.0 : 0.0)) - (darkMix ?? (dark ? 1.0 : 0.0)))
              .abs() >
          0.002 ||
      (old.specular - specular).abs() > 0.005 ||
      old.borderColor != borderColor ||
      (old.lightShift - lightShift).abs() > 0.005;
}

class _GlassOuterShadow extends CustomPainter {
  const _GlassOuterShadow({
    required this.radius,
    required this.dark,
    this.opacity = 1.0,
    required this.blurRadius,
    this.spreadRadius = 0.0,
    required this.offset,
    required this.alpha,
  });

  final double radius;
  final bool dark;
  final double opacity;
  final double blurRadius;
  final double spreadRadius;
  final Offset offset;
  final double alpha;

  @override
  void paint(Canvas canvas, Size size) {
    final op = opacity.clamp(0.0, 1.0);
    if (size.isEmpty || op <= 0.01 || alpha * op <= 0.005) return;
    final bounds = Offset.zero & size;
    final clampedR = math.min(radius, math.min(size.width, size.height) * 0.5);
    final shape = RRect.fromRectAndRadius(bounds, Radius.circular(clampedR));
    final margin =
        blurRadius * 2.5 + offset.distance + spreadRadius.abs() + 16.0;
    final mask = Path()
      ..fillType = PathFillType.evenOdd
      ..addRect(bounds.inflate(margin))
      ..addRRect(shape);
    canvas.save();
    canvas.clipPath(mask);
    final shadow = BoxShadow(
      color: (dark ? Colors.black : const Color(0xFF0F172A)).withValues(
        alpha: (alpha * op).clamp(0.0, 1.0),
      ),
      blurRadius: blurRadius,
      offset: offset,
      spreadRadius: spreadRadius,
    );
    final shifted = shape.shift(offset);
    final drawShape =
        spreadRadius == 0.0 ? shifted : shifted.inflate(spreadRadius);
    if (drawShape.width > 0 && drawShape.height > 0) {
      canvas.drawRRect(drawShape, shadow.toPaint());
    }
    canvas.restore();
  }

  @override
  bool shouldRepaint(_GlassOuterShadow old) =>
      old.radius != radius ||
      old.dark != dark ||
      (old.opacity - opacity).abs() > 0.005 ||
      old.blurRadius != blurRadius ||
      old.spreadRadius != spreadRadius ||
      old.offset != offset ||
      (old.alpha - alpha).abs() > 0.005;
}

class _GlassCardShadow extends CustomPainter {
  const _GlassCardShadow(this.radius, this.dark, {this.elevated = false});
  final double radius;
  final bool dark;
  final bool elevated;

  @override
  void paint(Canvas canvas, Size size) {
    final bounds = Offset.zero & size;
    final shape = RRect.fromRectAndRadius(bounds, Radius.circular(radius));
    final mask = Path()
      ..fillType = PathFillType.evenOdd
      ..addRect(bounds.inflate(80))
      ..addRRect(shape);
    canvas.save();
    canvas.clipPath(mask);
    final baseColor = dark ? Colors.black : const Color(0xFF0F172A);
    final shadow = BoxShadow(
      color: baseColor.withValues(
        alpha: elevated ? (dark ? .62 : .22) : (dark ? .55 : .16),
      ),
      blurRadius: elevated ? (dark ? 38 : 34) : (dark ? 30 : 24),
      offset: Offset(0, elevated ? (dark ? 14 : 12) : (dark ? 10 : 8)),
      spreadRadius: elevated ? -8 : -12,
    );
    canvas.drawRRect(shape.shift(shadow.offset).inflate(shadow.spreadRadius), shadow.toPaint());
    canvas.drawRRect(
      shape.inflate(.5),
      Paint()..color = baseColor.withValues(alpha: dark ? .6 : (elevated ? .11 : .08)),
    );
    canvas.restore();
  }

  @override
  bool shouldRepaint(_GlassCardShadow old) =>
      old.radius != radius || old.dark != dark || old.elevated != elevated;
}

class GlassApiGate extends StatelessWidget {
  final (String, String, bool)? mask;
  final Widget child;
  const GlassApiGate({super.key, required this.mask, required this.child});

  @override
  Widget build(BuildContext context) {
    final c = SingboardColors.of(context);
    final status = mask;
    return Stack(fit: StackFit.expand, children: [
      ExcludeFocus(excluding: status != null, child: ExcludeSemantics(excluding: status != null, child: IgnorePointer(ignoring: status != null, child: child))),
      AnimatedSwitcher(
        duration: Duration(milliseconds: MediaQuery.disableAnimationsOf(context) ? 0 : 200),
        child: status == null ? const SizedBox.shrink() : ClipRect(
          key: ValueKey(status.$1),
          child: BackdropFilter(filter: ui.ImageFilter.blur(sigmaX: 10, sigmaY: 10),
            child: Container(alignment: Alignment.center, padding: const EdgeInsets.symmetric(horizontal: 24),
              color: c.page.withValues(alpha: .55),
              child: Semantics(liveRegion: true, child: Column(mainAxisSize: MainAxisSize.min, children: [
                if (status.$3) SizedBox.square(dimension: 40, child: CircularProgressIndicator(color: c.muted))
                else PanelIcon('power', size: 56, color: c.ink.withValues(alpha: .5)),
                const SizedBox(height: 16),
                Text(status.$1, textAlign: TextAlign.center, style: TextStyle(color: c.ink, fontWeight: FontWeight.w600, fontSize: 18)),
                const SizedBox(height: 4),
                Text(status.$2, textAlign: TextAlign.center, style: TextStyle(color: c.muted, fontSize: 14)),
              ])))),
        )),
    ]);
  }
}

class GlassHeaderPill extends StatelessWidget {
  final Widget child;
  final EdgeInsetsGeometry padding;
  final double? height;
  final double? width;
  final double opacity;

  const GlassHeaderPill({
    super.key,
    required this.child,
    this.padding = EdgeInsets.zero,
    this.height = 34,
    this.width,
    this.opacity = 1.0,
  });

  @override
  Widget build(BuildContext context) {
    final c = SingboardColors.of(context);
    final scope = GlassScope.of(context);
    final t = scope.tint.clamp(0.0, 1.0);
    final op = opacity.clamp(0.0, 1.0);
    final blur = _glassFloatingBlurSigma(t) * op;
    Widget content = Padding(
      padding: padding,
      child: width != null
          ? Center(child: child)
          : Center(widthFactor: 1.0, heightFactor: height != null ? null : 1.0, child: child),
    );
    if (width != null || height != null) {
      content = SizedBox(width: width, height: height, child: content);
    }
    final body = CustomPaint(
      foregroundPainter: _GlassRimPainter(
        radius: 999,
        dark: c.dark,
        darkMix: scope.darkMix,
        specular: _glassLensStrength(t) * op,
      ),
      child: DecoratedBox(
        decoration: BoxDecoration(
          color: c.floatingGlassRgb.withValues(
            alpha: scope.floatingAlpha(c.dark) * op,
          ),
          image: op > 0.02 ? scope.grain : null,
          borderRadius: BorderRadius.circular(999),
        ),
        child: content,
      ),
    );
    return CustomPaint(
      painter: op > 0.02
          ? _GlassOuterShadow(
              radius: 999,
              dark: c.dark,
              opacity: op,
              blurRadius: c.dark ? 16 : 14,
              spreadRadius: c.dark ? -4 : -2,
              offset: Offset(0, c.dark ? 5 : 3),
              alpha: c.dark ? 0.44 : 0.11,
            )
          : null,
      child: ClipRRect(
        borderRadius: BorderRadius.circular(999),
        child: op > 0.02
            ? _GlassFilter(
                blur: blur,
                radius: 999,
                rim: 14,
                amount: 9 * op,
                spread: 0.055,
                specular: 0.85 * op,
                child: body,
              )
            : body,
      ),
    );
  }
}

class GlassTopScrollEdge extends SingleChildRenderObjectWidget {
  final double progress;
  final double topInset;
  final double headerHeight;
  final double bottomProgress;
  final double bottomGap;
  final double bottomBarHeight;

  const GlassTopScrollEdge({
    super.key,
    required this.progress,
    required this.topInset,
    this.headerHeight = 52.0,
    this.bottomProgress = 0.0,
    this.bottomGap = 0.0,
    this.bottomBarHeight = 0.0,
    required super.child,
  });

  @override
  RenderObject createRenderObject(BuildContext context) {
    final scope = context.dependOnInheritedWidgetOfExactType<GlassScope>();
    final c = SingboardColors.of(context);
    return _RenderTopScrollEdge(
      progress: progress,
      topInset: topInset,
      headerHeight: headerHeight,
      bottomProgress: bottomProgress,
      bottomGap: bottomGap,
      bottomBarHeight: bottomBarHeight,
      hasScope: scope != null,
      hasWallpaper: scope?.hasWallpaper ?? false,
      darkMix: scope?.darkMix ?? (c.dark ? 1.0 : 0.0),
      pageColor: c.page,
      lightBackdrop: scope?.lightTonedWallpaper,
      darkBackdrop: scope?.darkTonedWallpaper,
      screenSize: MediaQuery.sizeOf(context),
    );
  }

  @override
  void updateRenderObject(
    BuildContext context,
    covariant _RenderTopScrollEdge renderObject,
  ) {
    final scope = context.dependOnInheritedWidgetOfExactType<GlassScope>();
    final c = SingboardColors.of(context);
    renderObject
      ..progress = progress
      ..topInset = topInset
      ..headerHeight = headerHeight
      ..bottomProgress = bottomProgress
      ..bottomGap = bottomGap
      ..bottomBarHeight = bottomBarHeight
      ..hasScope = scope != null
      ..hasWallpaper = scope?.hasWallpaper ?? false
      ..darkMix = scope?.darkMix ?? (c.dark ? 1.0 : 0.0)
      ..pageColor = c.page
      ..lightBackdrop = scope?.lightTonedWallpaper
      ..darkBackdrop = scope?.darkTonedWallpaper
      ..screenSize = MediaQuery.sizeOf(context);
  }
}

class _RenderTopScrollEdge extends RenderProxyBox {
  _RenderTopScrollEdge({
    required double progress,
    required double topInset,
    required double headerHeight,
    required double bottomProgress,
    required double bottomGap,
    required double bottomBarHeight,
    required bool hasScope,
    required bool hasWallpaper,
    required double darkMix,
    required Color pageColor,
    required ui.Image? lightBackdrop,
    required ui.Image? darkBackdrop,
    required Size screenSize,
  }) : _progress = progress,
       _topInset = topInset,
       _headerHeight = headerHeight,
       _bottomProgress = bottomProgress,
       _bottomGap = bottomGap,
       _bottomBarHeight = bottomBarHeight,
       _hasScope = hasScope,
       _hasWallpaper = hasWallpaper,
       _darkMix = darkMix,
       _pageColor = pageColor,
       _lightBackdrop = lightBackdrop,
       _darkBackdrop = darkBackdrop,
       _screenSize = screenSize;

  bool get _hasTop => _progress > 0.002;
  bool get _hasBottom => _bottomProgress > 0.002 && _bottomBarHeight > 1.0;
  bool get _active => _hasTop || _hasBottom;

  bool get _hasBackdropImages {
    final dm = _darkMix.clamp(0.0, 1.0);
    if (dm <= 0.001) return _lightBackdrop != null;
    if (dm >= 0.999) return _darkBackdrop != null;
    return _lightBackdrop != null && _darkBackdrop != null;
  }

  bool get _useStripOverlay =>
      _hasScope &&
      !_screenSize.isEmpty &&
      (!_hasWallpaper || _hasBackdropImages);

  bool get _needsMaskLayer => _active && !_useStripOverlay;

  double _progress;
  set progress(double value) {
    final next = value.clamp(0.0, 1.0);
    if ((_progress - next).abs() < 0.002) return;
    final wasMask = _needsMaskLayer;
    _progress = next;
    if (wasMask != _needsMaskLayer) {
      markNeedsCompositingBitsUpdate();
    }
    markNeedsPaint();
  }

  double _topInset;
  set topInset(double value) {
    if ((_topInset - value).abs() < 0.1) return;
    _topInset = value;
    markNeedsPaint();
  }

  double _headerHeight;
  set headerHeight(double value) {
    if ((_headerHeight - value).abs() < 0.1) return;
    _headerHeight = value;
    markNeedsPaint();
  }

  double _bottomProgress;
  set bottomProgress(double value) {
    final next = value.clamp(0.0, 1.0);
    if ((_bottomProgress - next).abs() < 0.002) return;
    final wasMask = _needsMaskLayer;
    _bottomProgress = next;
    if (wasMask != _needsMaskLayer) {
      markNeedsCompositingBitsUpdate();
    }
    markNeedsPaint();
  }

  double _bottomGap;
  set bottomGap(double value) {
    if ((_bottomGap - value).abs() < 0.1) return;
    _bottomGap = value;
    markNeedsPaint();
  }

  double _bottomBarHeight;
  set bottomBarHeight(double value) {
    if ((_bottomBarHeight - value).abs() < 0.1) return;
    final wasMask = _needsMaskLayer;
    _bottomBarHeight = value;
    if (wasMask != _needsMaskLayer) {
      markNeedsCompositingBitsUpdate();
    }
    markNeedsPaint();
  }

  bool _hasScope;
  set hasScope(bool value) {
    if (_hasScope == value) return;
    final wasMask = _needsMaskLayer;
    _hasScope = value;
    if (wasMask != _needsMaskLayer) {
      markNeedsCompositingBitsUpdate();
    }
    markNeedsPaint();
  }

  bool _hasWallpaper;
  set hasWallpaper(bool value) {
    if (_hasWallpaper == value) return;
    final wasMask = _needsMaskLayer;
    _hasWallpaper = value;
    if (wasMask != _needsMaskLayer) {
      markNeedsCompositingBitsUpdate();
    }
    markNeedsPaint();
  }

  double _darkMix;
  set darkMix(double value) {
    final next = value.clamp(0.0, 1.0);
    if ((_darkMix - next).abs() < 0.002) return;
    final wasMask = _needsMaskLayer;
    _darkMix = next;
    if (wasMask != _needsMaskLayer) {
      markNeedsCompositingBitsUpdate();
    }
    markNeedsPaint();
  }

  Color _pageColor;
  set pageColor(Color value) {
    if (_pageColor == value) return;
    _pageColor = value;
    markNeedsPaint();
  }

  ui.Image? _lightBackdrop;
  set lightBackdrop(ui.Image? value) {
    if (identical(_lightBackdrop, value)) return;
    final wasMask = _needsMaskLayer;
    _lightBackdrop = value;
    if (wasMask != _needsMaskLayer) {
      markNeedsCompositingBitsUpdate();
    }
    markNeedsPaint();
  }

  ui.Image? _darkBackdrop;
  set darkBackdrop(ui.Image? value) {
    if (identical(_darkBackdrop, value)) return;
    final wasMask = _needsMaskLayer;
    _darkBackdrop = value;
    if (wasMask != _needsMaskLayer) {
      markNeedsCompositingBitsUpdate();
    }
    markNeedsPaint();
  }

  Size _screenSize;
  set screenSize(Size value) {
    if (_screenSize == value) return;
    final wasMask = _needsMaskLayer;
    _screenSize = value;
    if (wasMask != _needsMaskLayer) {
      markNeedsCompositingBitsUpdate();
    }
    markNeedsPaint();
  }

  @override
  bool get alwaysNeedsCompositing => _needsMaskLayer;

  void _drawCoverImage(
    Canvas canvas,
    ui.Image img,
    Offset origin,
    double alpha,
  ) {
    final sw = img.width.toDouble();
    final sh = img.height.toDouble();
    if (sw <= 0 || sh <= 0) return;
    final scale = math.max(_screenSize.width / sw, _screenSize.height / sh);
    final dw = sw * scale;
    final dh = sh * scale;
    final dst = Rect.fromLTWH(
      origin.dx + (_screenSize.width - dw) * 0.5,
      origin.dy + (_screenSize.height - dh) * 0.5,
      dw,
      dh,
    );
    final paint = Paint()..filterQuality = FilterQuality.medium;
    if (alpha < 0.999) {
      paint.color = Colors.white.withValues(alpha: alpha);
    }
    canvas.drawImageRect(img, Rect.fromLTWH(0, 0, sw, sh), dst, paint);
  }

  void _paintBackdropStrip(
    Canvas canvas,
    Rect stripRect,
    Offset backdropOrigin,
    List<Color> colors,
    List<double> stops,
  ) {
    canvas.saveLayer(stripRect, Paint());
    canvas.clipRect(stripRect);
    final dm = _darkMix.clamp(0.0, 1.0);
    if (_hasWallpaper) {
      canvas.drawRect(stripRect, Paint()..color = _pageColor);
    }
    if (dm <= 0.001 && _lightBackdrop != null) {
      _drawCoverImage(canvas, _lightBackdrop!, backdropOrigin, 1.0);
    } else if (dm >= 0.999 && _darkBackdrop != null) {
      _drawCoverImage(canvas, _darkBackdrop!, backdropOrigin, 1.0);
    } else if (_lightBackdrop != null && _darkBackdrop != null) {
      _drawCoverImage(canvas, _lightBackdrop!, backdropOrigin, 1.0);
      _drawCoverImage(canvas, _darkBackdrop!, backdropOrigin, dm);
    } else {
      canvas.save();
      canvas.translate(backdropOrigin.dx, backdropOrigin.dy);
      _DefaultAuroraPainter(dm).paint(canvas, _screenSize);
      canvas.restore();
    }
    canvas.drawRect(
      stripRect,
      Paint()
        ..blendMode = BlendMode.dstIn
        ..shader = ui.Gradient.linear(
          stripRect.topLeft,
          stripRect.bottomLeft,
          colors,
          stops,
          ui.TileMode.clamp,
        ),
    );
    canvas.restore();
  }

  @override
  void paint(PaintingContext context, Offset offset) {
    if (!_active || size.isEmpty || size.height <= 1.0) {
      layer = null;
      super.paint(context, offset);
      return;
    }
    final h = size.height;
    if (_useStripOverlay) {
      layer = null;
      super.paint(context, offset);
      final global = localToGlobal(Offset.zero);
      final backdropOrigin =
          global.dx.isFinite && global.dy.isFinite ? offset - global : offset;
      final canvas = context.canvas;
      if (_hasTop) {
        final fadeEnd = math.min(h * 0.45, _topInset + _headerHeight + 2.0);
        if (fadeEnd > 1.0) {
          final statusEnd = math.min(fadeEnd, _topInset + 8.0);
          final mid = (statusEnd + fadeEnd) * 0.5;
          final p = _progress;
          final stripRect = Rect.fromLTWH(
            offset.dx,
            offset.dy,
            size.width,
            fadeEnd,
          );
          _paintBackdropStrip(
            canvas,
            stripRect,
            backdropOrigin,
            [
              Color.fromRGBO(255, 255, 255, p.clamp(0.0, 1.0)),
              Color.fromRGBO(255, 255, 255, (p * 0.96).clamp(0.0, 1.0)),
              Color.fromRGBO(255, 255, 255, (p * 0.50).clamp(0.0, 1.0)),
              const Color(0x00FFFFFF),
            ],
            [
              0.0,
              (statusEnd / fadeEnd).clamp(0.0, 1.0),
              (mid / fadeEnd).clamp(0.0, 1.0),
              1.0,
            ],
          );
        }
      }
      if (_hasBottom) {
        final span = math.min(h * 0.45, _bottomGap + _bottomBarHeight + 4.0);
        if (span > 1.0) {
          final botStart = (h - span).clamp(0.0, h);
          final botMid =
              (h - (_bottomGap + _bottomBarHeight * 0.46)).clamp(botStart, h);
          final botRim = (h - (_bottomGap + 3.0)).clamp(botMid, h);
          final botClear =
              (h - math.max(0.0, _bottomGap - 3.0)).clamp(botRim, h);
          final bp = _bottomProgress;
          final endColor = Color.fromRGBO(255, 255, 255, bp.clamp(0.0, 1.0));
          final stripRect = Rect.fromLTWH(
            offset.dx,
            offset.dy + botStart,
            size.width,
            h - botStart,
          );
          final stripH = math.max(1.0, h - botStart);
          _paintBackdropStrip(
            canvas,
            stripRect,
            backdropOrigin,
            [
              const Color(0x00FFFFFF),
              Color.fromRGBO(255, 255, 255, (bp * 0.44).clamp(0.0, 1.0)),
              Color.fromRGBO(255, 255, 255, (bp * 0.96).clamp(0.0, 1.0)),
              endColor,
              endColor,
            ],
            [
              0.0,
              ((botMid - botStart) / stripH).clamp(0.0, 1.0),
              ((botRim - botStart) / stripH).clamp(0.0, 1.0),
              ((botClear - botStart) / stripH).clamp(0.0, 1.0),
              1.0,
            ],
          );
        }
      }
      return;
    }
    final colors = <Color>[];
    final stops = <double>[];
    if (_hasTop) {
      final fadeEnd = math.min(h * 0.45, _topInset + _headerHeight + 2.0);
      if (fadeEnd > 1.0) {
        final statusEnd = math.min(fadeEnd, _topInset + 8.0);
        final mid = (statusEnd + fadeEnd) * 0.5;
        final p = _progress;
        colors.addAll([
          Color.fromRGBO(255, 255, 255, (1.0 - p).clamp(0.0, 1.0)),
          Color.fromRGBO(255, 255, 255, (1.0 - p * 0.96).clamp(0.0, 1.0)),
          Color.fromRGBO(255, 255, 255, (1.0 - p * 0.50).clamp(0.0, 1.0)),
          const Color(0xFFFFFFFF),
        ]);
        stops.addAll([
          0.0,
          (statusEnd / h).clamp(0.0, 1.0),
          (mid / h).clamp(0.0, 1.0),
          (fadeEnd / h).clamp(0.0, 1.0),
        ]);
      } else {
        colors.add(const Color(0xFFFFFFFF));
        stops.add(0.0);
      }
    } else {
      colors.add(const Color(0xFFFFFFFF));
      stops.add(0.0);
    }
    if (_hasBottom) {
      final span = math.min(h * 0.45, _bottomGap + _bottomBarHeight + 4.0);
      final botStart = (h - span).clamp(0.0, h);
      final botMid = (h - (_bottomGap + _bottomBarHeight * 0.46)).clamp(botStart, h);
      final botRim = (h - (_bottomGap + 3.0)).clamp(botMid, h);
      final botClear = (h - math.max(0.0, _bottomGap - 3.0)).clamp(botRim, h);
      final bp = _bottomProgress;
      final floor = stops.last;
      final sStart = math.max(floor, (botStart / h).clamp(0.0, 1.0));
      final sMid = math.max(sStart, (botMid / h).clamp(0.0, 1.0));
      final sRim = math.max(sMid, (botRim / h).clamp(0.0, 1.0));
      final sClear = math.max(sRim, (botClear / h).clamp(0.0, 1.0));
      final endColor = Color.fromRGBO(255, 255, 255, (1.0 - bp).clamp(0.0, 1.0));
      colors.addAll([
        const Color(0xFFFFFFFF),
        Color.fromRGBO(255, 255, 255, (1.0 - bp * 0.44).clamp(0.0, 1.0)),
        Color.fromRGBO(255, 255, 255, (1.0 - bp * 0.96).clamp(0.0, 1.0)),
        endColor,
        endColor,
      ]);
      stops.addAll([sStart, sMid, sRim, sClear, 1.0]);
    } else {
      colors.add(const Color(0xFFFFFFFF));
      stops.add(1.0);
    }
    final shader = ui.Gradient.linear(
      Offset(offset.dx, offset.dy),
      Offset(offset.dx, offset.dy + h),
      colors,
      stops,
      ui.TileMode.clamp,
    );
    final maskLayer = (layer as ShaderMaskLayer?) ?? ShaderMaskLayer();
    maskLayer
      ..shader = shader
      ..maskRect = offset & size
      ..blendMode = BlendMode.dstIn;
    layer = maskLayer;
    context.pushLayer(maskLayer, super.paint, offset);
  }
}

class GlassStatusPill extends StatelessWidget {
  final bool connected;
  final bool busy;
  final String statusText;
  final bool compact;
  final double glassOpacity;
  final VoidCallback? onTap;

  const GlassStatusPill({
    super.key,
    required this.connected,
    this.busy = false,
    required this.statusText,
    this.compact = false,
    this.glassOpacity = 1.0,
    this.onTap,
  });

  @override
  Widget build(BuildContext context) {
    final c = SingboardColors.of(context);
    final pill = GlassHeaderPill(
      height: 34,
      opacity: glassOpacity,
      padding: EdgeInsets.symmetric(horizontal: compact ? 10 : 12),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (busy)
            SizedBox.square(
              dimension: 12,
              child: CircularProgressIndicator(
                strokeWidth: 2,
                color: c.warning,
              ),
            )
          else
            Container(
              width: 14,
              height: 14,
              decoration: BoxDecoration(
                shape: BoxShape.circle,
                color: connected ? c.successSoft : c.dangerSoft,
              ),
              alignment: Alignment.center,
              child: Container(
                width: 8,
                height: 8,
                decoration: BoxDecoration(
                  shape: BoxShape.circle,
                  color: connected ? c.success : c.error,
                ),
              ),
            ),
          const SizedBox(width: 5),
          Text(
            statusText,
            style: TextStyle(
              fontSize: compact ? 11.5 : 12,
              height: 16 / 12,
              fontFeatures: const [FontFeature.tabularFigures()],
              fontWeight: FontWeight.w500,
              color: c.ink,
            ),
          ),
        ],
      ),
    );
    if (onTap == null) return pill;
    return _GlassPressScale(
      child: GestureDetector(onTap: onTap, child: pill),
    );
  }
}

class GlassAppHeader extends StatelessWidget {
  final String title;
  final String? scrolledTitle;
  final Widget? leading;
  final bool scrolled;
  final double scrollProgress;
  final bool showStatusPill;
  final double statusPillOpacity;
  final bool compactStatusPill;
  final bool connected;
  final bool busy;
  final String statusText;
  final VoidCallback? onStatusTap;
  final VoidCallback? onSettingsTap;

  const GlassAppHeader({
    super.key,
    this.title = 'singboard',
    this.scrolledTitle,
    this.leading,
    this.scrolled = false,
    this.scrollProgress = 0.0,
    required this.showStatusPill,
    this.statusPillOpacity = 1.0,
    this.compactStatusPill = false,
    required this.connected,
    this.busy = false,
    required this.statusText,
    this.onStatusTap,
    this.onSettingsTap,
  });

  @override
  Widget build(BuildContext context) {
    final c = SingboardColors.of(context);
    final progress = (scrollProgress > 0 ? scrollProgress : (scrolled ? 1.0 : 0.0)).clamp(0.0, 1.0);
    final titleStyle = TextStyle(
      fontSize: 15,
      fontWeight: FontWeight.w600,
      letterSpacing: -0.2,
      color: c.ink,
    );
    final Widget defaultTitle = scrolledTitle != null && scrolledTitle != title
        ? Stack(
            alignment: Alignment.centerLeft,
            children: [
              Opacity(
                opacity: (1.0 - progress).clamp(0.0, 1.0),
                child: Transform.translate(
                  offset: Offset(0, -4.0 * progress),
                  child: Text(
                    title,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: titleStyle,
                  ),
                ),
              ),
              Opacity(
                opacity: progress,
                child: Transform.translate(
                  offset: Offset(0, 6.0 * (1.0 - progress)),
                  child: Text(
                    scrolledTitle!,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: titleStyle,
                  ),
                ),
              ),
            ],
          )
        : Text(
            title,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: titleStyle,
          );
    final pillOp = statusPillOpacity.clamp(0.0, 1.0);
    return Padding(
      padding: EdgeInsets.only(
        top: MediaQuery.paddingOf(context).top,
        left: panelGutter(context) + MediaQuery.paddingOf(context).left,
        right: panelGutter(context) + MediaQuery.paddingOf(context).right,
      ),
      child: SizedBox(
        height: 52,
        child: Row(
          children: [
            if (leading != null)
              Expanded(
                child: Align(
                  alignment: Alignment.centerLeft,
                  child: leading!,
                ),
              )
            else
              Expanded(
                child: Align(
                  alignment: Alignment.centerLeft,
                  child: GlassHeaderPill(
                    height: 34,
                    padding: const EdgeInsets.only(left: 6, right: 12),
                    child: Row(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        ClipRRect(
                          borderRadius: BorderRadius.circular(999),
                          child: Image.asset(
                            'assets/favicon.png',
                            width: 22,
                            height: 22,
                          ),
                        ),
                        const SizedBox(width: 7),
                        Flexible(child: defaultTitle),
                      ],
                    ),
                  ),
                ),
              ),
            if (showStatusPill && pillOp > 0.01) ...[
              const SizedBox(width: 8),
              Opacity(
                opacity: pillOp,
                child: IgnorePointer(
                  ignoring: pillOp < 0.5,
                  child: GlassStatusPill(
                    connected: connected,
                    busy: busy,
                    statusText: statusText,
                    compact: compactStatusPill,
                    glassOpacity: pillOp,
                    onTap: onStatusTap,
                  ),
                ),
              ),
            ],
            if (onSettingsTap != null) ...[
              const SizedBox(width: 8),
              Tooltip(
                message: '设置',
                child: Semantics(
                  button: true,
                  label: '设置',
                  child: _GlassPressScale(
                    child: GlassHeaderPill(
                      width: 34,
                      height: 34,
                      child: Material(
                        color: Colors.transparent,
                        child: InkWell(
                          customBorder: const CircleBorder(),
                          onTap: onSettingsTap,
                          child: SizedBox.square(
                            dimension: 34,
                            child: Center(
                              child: PanelIcon('settings', size: 17, color: c.ink),
                            ),
                          ),
                        ),
                      ),
                    ),
                  ),
                ),
              ),
            ],
          ],
        ),
      ),
    );
  }
}

class GlassSearchField extends StatelessWidget {
  final String hint;
  final String value;
  final ValueChanged<String> onChanged;
  final TextEditingController? controller;
  final FocusNode? focusNode;

  const GlassSearchField({
    super.key,
    required this.hint,
    required this.value,
    required this.onChanged,
    this.controller,
    this.focusNode,
  });

  @override
  Widget build(BuildContext context) {
    final c = SingboardColors.of(context);
    return GlassControl(
      radius: 10,
      child: ConstrainedBox(
        constraints: const BoxConstraints(minHeight: 32),
        child: TextField(
          controller: controller,
          focusNode: focusNode,
          onChanged: onChanged,
          style: TextStyle(fontSize: 14, color: c.ink),
          decoration: InputDecoration(
            isDense: true,
            border: InputBorder.none,
            contentPadding: const EdgeInsets.symmetric(vertical: 5),
            prefixIcon: Center(widthFactor: 1, child: PanelIcon('search', size: 16, color: c.muted)),
            prefixIconConstraints: const BoxConstraints(
              minWidth: 32,
              minHeight: 32,
            ),
            hintText: hint,
            hintStyle: TextStyle(fontSize: 14, color: c.muted),
            suffixIcon: value.isNotEmpty
                ? IconButton(
                    icon: PanelIcon('x-small', size: 10, color: c.muted),
                    onPressed: () {
                      controller?.clear();
                      onChanged('');
                    },
                  )
                : null,
          ),
        ),
      ),
    );
  }
}

class GlassSegmented<T> extends StatefulWidget {
  final List<(T, String)> items;
  final Map<T, int>? counts;
  final Map<T, String>? badges;
  final bool compact;
  final bool floating;
  final T value;
  final ValueChanged<T> onChanged;

  const GlassSegmented({
    super.key,
    required this.items,
    this.counts,
    this.badges,
    this.compact = false,
    this.floating = false,
    required this.value,
    required this.onChanged,
  });

  @override
  State<GlassSegmented<T>> createState() => _GlassSegmentedState<T>();
}

class _GlassSegmentedState<T> extends State<GlassSegmented<T>> {
  final GlobalKey _stackKey = GlobalKey();
  final Map<T, GlobalKey> _itemKeys = {};
  double? _lensLeft;
  double? _lensWidth;
  bool _ready = false;

  GlobalKey _keyFor(T key) => _itemKeys.putIfAbsent(key, GlobalKey.new);

  @override
  void initState() {
    super.initState();
    _scheduleMeasure();
  }

  @override
  void didUpdateWidget(GlassSegmented<T> old) {
    super.didUpdateWidget(old);
    final activeKeys = {for (final (k, _) in widget.items) k};
    _itemKeys.removeWhere((k, _) => !activeKeys.contains(k));
    _scheduleMeasure();
  }

  void _scheduleMeasure() {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      final stackBox =
          _stackKey.currentContext?.findRenderObject() as RenderBox?;
      final itemBox =
          _itemKeys[widget.value]?.currentContext?.findRenderObject()
              as RenderBox?;
      if (stackBox == null || itemBox == null || !stackBox.hasSize || !itemBox.hasSize) {
        return;
      }
      final offset = itemBox.localToGlobal(Offset.zero, ancestor: stackBox);
      final nextLeft = offset.dx;
      final nextWidth = itemBox.size.width;
      if (_lensLeft != nextLeft || _lensWidth != nextWidth || !_ready) {
        setState(() {
          _lensLeft = nextLeft;
          _lensWidth = nextWidth;
          _ready = true;
        });
      }
    });
  }

  BoxDecoration _lensDecoration(
    SingboardColors c,
    ({Color bg, Color border, Color ink}) sel,
  ) => BoxDecoration(
    color: sel.bg,
    borderRadius: BorderRadius.circular(999),
    border: Border.all(color: sel.border, width: 0.85),
    boxShadow: [
      BoxShadow(
        color: Colors.black.withValues(alpha: c.dark ? 0.22 : 0.08),
        blurRadius: c.dark ? 8 : 6,
        offset: const Offset(0, 1.5),
      ),
    ],
  );

  @override
  Widget build(BuildContext context) {
    final c = SingboardColors.of(context);
    final scope = GlassScope.of(context);
    final sel = scope.navSelectionStyle(c, barAlpha: scope.controlAlpha);
    final disableAnim = MediaQuery.disableAnimationsOf(context);
    final showSlider = _ready && _lensLeft != null && _lensWidth != null;

    final inner = Padding(
      padding: const EdgeInsets.all(2.5),
      child: Stack(
          key: _stackKey,
          children: [
            if (showSlider)
              AnimatedPositioned(
                duration: disableAnim
                    ? Duration.zero
                    : const Duration(milliseconds: 240),
                curve: Curves.easeOutCubic,
                left: _lensLeft!,
                top: 0,
                bottom: 0,
                width: _lensWidth!,
                child: IgnorePointer(
                  child: DecoratedBox(decoration: _lensDecoration(c, sel)),
                ),
              ),
            Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                for (final (key, label) in widget.items)
                  Builder(
                    builder: (_) {
                      final selected = key == widget.value;
                      final count = widget.counts?[key];
                      final badge = widget.badges?[key] ?? (count != null ? '$count' : null);
                      final fg = selected ? sel.ink : c.ink;
                      return GestureDetector(
                        key: _keyFor(key),
                        behavior: HitTestBehavior.opaque,
                        onTap: () => widget.onChanged(key),
                        child: Container(
                          padding: EdgeInsets.symmetric(
                            horizontal: widget.compact ? 9.5 : 11,
                            vertical: widget.compact ? 4.5 : 5,
                          ),
                          decoration: !showSlider && selected
                              ? _lensDecoration(c, sel)
                              : null,
                          child: Row(
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              Text(
                                label,
                                style: TextStyle(
                                  fontSize: 12,
                                  fontWeight: selected
                                      ? FontWeight.w600
                                      : FontWeight.w500,
                                  color: selected
                                      ? fg
                                      : fg.withValues(alpha: 0.68),
                                ),
                              ),
                              if (badge != null && badge.isNotEmpty) ...[
                                const SizedBox(width: 5),
                                Container(
                                  padding: const EdgeInsets.symmetric(
                                    horizontal: 5.5,
                                    vertical: 1,
                                  ),
                                  decoration: BoxDecoration(
                                    color: fg.withValues(
                                      alpha: selected
                                          ? (c.dark ? 0.16 : 0.10)
                                          : (c.dark ? 0.08 : 0.05),
                                    ),
                                    borderRadius: BorderRadius.circular(999),
                                  ),
                                  child: Text(
                                    badge,
                                    style: TextStyle(
                                      fontSize: 10.5,
                                      fontWeight: FontWeight.w500,
                                      color: fg.withValues(
                                        alpha: selected ? 0.78 : 0.48,
                                      ),
                                      fontFeatures: const [
                                        FontFeature.tabularFigures(),
                                      ],
                                    ),
                                  ),
                                ),
                              ],
                            ],
                          ),
                        ),
                      );
                    },
                  ),
              ],
            ),
          ],
        ),
      );
    if (widget.floating) {
      return GlassHeaderPill(height: null, child: inner);
    }
    return GlassControl(
      radius: 999,
      tint: c.segmentTrack,
      child: inner,
    );
  }
}

class GlassToggle extends StatelessWidget {
  const GlassToggle({super.key, required this.value, required this.onChanged});
  final bool value;
  final ValueChanged<bool>? onChanged;
  @override
  Widget build(BuildContext context) {
    final c = SingboardColors.of(context);
    return Semantics(toggled: value, enabled: onChanged != null, child: InkResponse(
      onTap: onChanged == null ? null : () => onChanged!(!value),
      radius: 21,
      child: Padding(padding: const EdgeInsets.symmetric(vertical: 6), child: AnimatedOpacity(
        opacity:onChanged == null ? .45 : 1, duration: const Duration(milliseconds:150),
        child: AnimatedContainer(
          width: 32,height:20,padding:const EdgeInsets.all(1.5),duration:const Duration(milliseconds:160),
          decoration: BoxDecoration(color:value ? c.success : c.fill, borderRadius:BorderRadius.circular(12),border:Border.all(color:value ? c.success : c.muted.withValues(alpha:.5),width:1)),
          child: AnimatedAlign(alignment:value ? Alignment.centerRight : Alignment.centerLeft,duration:const Duration(milliseconds:160),curve:Curves.easeOut,
            child: Container(width:14,height:14,decoration:BoxDecoration(shape:BoxShape.circle,color:Colors.white,border:Border.all(width:.5,color:c.muted.withValues(alpha:.3)),boxShadow:[BoxShadow(color:Colors.black.withValues(alpha:.14),blurRadius:2,offset:const Offset(0,1))]))),
        ),
      )),
    ));
  }
}

class GlassTintSliderWidget extends StatelessWidget {
  final double value;
  final ValueChanged<double> onChanged;
  final ValueChanged<double>? onChangeEnd;

  const GlassTintSliderWidget({
    super.key,
    required this.value,
    required this.onChanged,
    this.onChangeEnd,
  });

  @override
  Widget build(BuildContext context) {
    final c = SingboardColors.of(context);
    double snap(double v) {
      final clamped = v.clamp(0.0, 1.0);
      if ((clamped - 0.5).abs() <= 0.012) return 0.5;
      return (clamped * 200).round() / 200;
    }
    return Row(children: [
      PanelIcon('glass-clear', size: 22, color: c.muted),
      const SizedBox(width: 12),
      Expanded(child: SizedBox(height: 36, child: LayoutBuilder(builder: (context, limits) =>
        Stack(alignment: Alignment.center, children: [
          for (final tick in [0.0, 0.5, 1.0])
            if ((value - tick).abs() >= 0.055)
              Positioned(left: 18.25 + (limits.maxWidth - 40) * tick, top: 27, child: Container(width: 3.5, height: 3.5, decoration: BoxDecoration(color: c.muted.withValues(alpha: .42), borderRadius: BorderRadius.circular(2)))),
          SliderTheme(data: SliderTheme.of(context).copyWith(
            trackHeight: 4, activeTrackColor: c.primary, inactiveTrackColor: c.fillStrong, thumbColor: Colors.white,
            overlayShape: SliderComponentShape.noOverlay, thumbShape: const _PillThumbShape(),
          ), child: Slider(value: value.clamp(0.0, 1.0), min: 0, max: 1,
            semanticFormatterCallback: (v) => '${(v*100).round()}%',
            onChanged: (v) {
              final next = snap(v);
              if (next == 0.5 && value != 0.5) HapticFeedback.selectionClick();
              onChanged(next);
            },
            onChangeEnd: (v) => onChangeEnd?.call(snap(v)),
          )),
        ])
      ))),
      const SizedBox(width: 12),
      PanelIcon('glass-tinted', size: 22, color: c.muted),
    ]);
  }
}

class GlassFontScaleSliderWidget extends StatelessWidget {
  final double value;
  final ValueChanged<double>? onChangeStart;
  final ValueChanged<double> onChanged;
  final ValueChanged<double>? onChangeEnd;

  const GlassFontScaleSliderWidget({
    super.key,
    required this.value,
    this.onChangeStart,
    required this.onChanged,
    this.onChangeEnd,
  });

  static const double minScale = 0.9;
  static const double maxScale = 1.4;

  static double _snap(double v) {
    final pos = ((v - minScale) / (maxScale - minScale)).clamp(0.0, 1.0);
    if ((pos - 0.2).abs() <= 0.012) return 1.0;
    final smooth = (pos * 200).round() / 200;
    return minScale + (maxScale - minScale) * smooth;
  }

  @override
  Widget build(BuildContext context) {
    final c = SingboardColors.of(context);
    final pos = ((value - minScale) / (maxScale - minScale)).clamp(0.0, 1.0);
    return Row(children: [
      SizedBox(
        width: 22,
        child: Center(
          child: Text(
            'A',
            textScaler: TextScaler.noScaling,
            style: TextStyle(fontSize: 12, fontWeight: FontWeight.w500, color: c.muted),
          ),
        ),
      ),
      const SizedBox(width: 12),
      Expanded(child: SizedBox(height: 36, child: LayoutBuilder(builder: (context, limits) =>
        Stack(alignment: Alignment.center, children: [
          for (final tick in [0.0, 0.2, 0.6, 1.0])
            if ((pos - tick).abs() >= 0.055)
              Positioned(left: 18.25 + (limits.maxWidth - 40) * tick, top: 27, child: Container(width: 3.5, height: 3.5, decoration: BoxDecoration(color: c.muted.withValues(alpha: .42), borderRadius: BorderRadius.circular(2)))),
          SliderTheme(data: SliderTheme.of(context).copyWith(
            trackHeight: 4, activeTrackColor: c.primary, inactiveTrackColor: c.fillStrong, thumbColor: Colors.white,
            overlayShape: SliderComponentShape.noOverlay, thumbShape: const _PillThumbShape(),
          ), child: Slider(value: value.clamp(minScale, maxScale), min: minScale, max: maxScale,
            semanticFormatterCallback: (v) => '${(v * 100).round()}%',
            onChangeStart: (v) => onChangeStart?.call(_snap(v)),
            onChanged: (v) {
              final next = _snap(v);
              if (next == 1.0 && value != 1.0) HapticFeedback.selectionClick();
              onChanged(next);
            },
            onChangeEnd: (v) => onChangeEnd?.call(_snap(v)),
          )),
        ])
      ))),
      const SizedBox(width: 12),
      SizedBox(
        width: 22,
        child: Center(
          child: Text(
            'A',
            textScaler: TextScaler.noScaling,
            style: TextStyle(fontSize: 19, fontWeight: FontWeight.w500, color: c.muted),
          ),
        ),
      ),
    ]);
  }
}

class _PillThumbShape extends SliderComponentShape {
  const _PillThumbShape();

  @override
  Size getPreferredSize(bool isEnabled, bool isDiscrete) => const Size(40, 26);

  @override
  void paint(
    PaintingContext context,
    Offset center, {
    required Animation<double> activationAnimation,
    required Animation<double> enableAnimation,
    required bool isDiscrete,
    required TextPainter labelPainter,
    required RenderBox parentBox,
    required SliderThemeData sliderTheme,
    required TextDirection textDirection,
    required double value,
    required double textScaleFactor,
    required Size sizeWithOverflow,
  }) {
    final canvas = context.canvas;
    final active = activationAnimation.value;
    final rect = RRect.fromRectAndRadius(
      Rect.fromCenter(
        center: center,
        width: 40 * (1 + .15 * active),
        height: 26 * (1 + .15 * active),
      ),
      const Radius.circular(18),
    );
    canvas.drawShadow(
      Path()..addRRect(rect),
      Colors.black.withValues(alpha: 0.22 - 0.08 * active),
      4 + 2 * active,
      false,
    );
    canvas.drawRRect(
      rect,
      Paint()..color = Colors.white.withValues(alpha: 1.0 - 0.78 * active),
    );
    if (active > 0.02) {
      canvas.drawRRect(
        rect.deflate(0.6),
        Paint()
          ..color = Colors.white.withValues(alpha: 0.78 * active)
          ..style = PaintingStyle.stroke
          ..strokeWidth = 1.2,
      );
    }
    canvas.drawRRect(
      rect,
      Paint()
        ..color = Colors.black.withValues(alpha: 0.08 + 0.06 * active)
        ..style = PaintingStyle.stroke
        ..strokeWidth = 0.6,
    );
  }
}

class _BackdropScrimPainter extends CustomPainter {
  final bool light;
  const _BackdropScrimPainter(this.light);

  @override
  void paint(Canvas canvas, Size size) {
    if (size.isEmpty) return;
    final rx = size.width * 0.5 + 24.0;
    final ry = size.height * 0.5 + 10.0;
    final base = light ? Colors.white : const Color(0xFF0C0E16);
    final peak = light ? 0.52 : 0.46;
    canvas.save();
    canvas.translate(size.width * 0.5, size.height * 0.5);
    canvas.scale(rx, ry);
    canvas.drawCircle(
      Offset.zero,
      1.0,
      Paint()
        ..shader = ui.Gradient.radial(
          Offset.zero,
          1.0,
          [
            base.withValues(alpha: peak),
            base.withValues(alpha: peak * 0.42),
            base.withValues(alpha: 0.0),
          ],
          const [0.0, 0.55, 1.0],
        ),
    );
    canvas.restore();
  }

  @override
  bool shouldRepaint(_BackdropScrimPainter old) => old.light != light;
}

class GlassSubpageHeader extends StatelessWidget {
  final String? title;
  final Widget? titleWidget;
  final bool centerTitle;
  final double scrollProgress;
  final bool showBottomBorder;
  final VoidCallback? onBack;
  final Widget? trailing;

  const GlassSubpageHeader({
    super.key,
    this.title,
    this.titleWidget,
    this.centerTitle = false,
    this.scrollProgress = 1.0,
    this.showBottomBorder = true,
    this.onBack,
    this.trailing,
  });

  static double totalHeight(BuildContext context) =>
      MediaQuery.paddingOf(context).top + 52;

  static BoxDecoration pillDecoration(
    SingboardColors c,
    GlassScope scope,
  ) {
    final t = scope.tint.clamp(0.0, 1.0);
    final lightInk = c.usesLightInk;
    final smoked = !c.dark && lightInk;
    return BoxDecoration(
      color: Color.lerp(
        c.fill,
        (smoked ? const Color(0xFF101420) : Colors.white).withValues(
          alpha: smoked ? .22 : (lightInk ? .14 : .28),
        ),
        1.0 - t,
      ),
      borderRadius: BorderRadius.circular(999),
      border: Border.all(
        color: Color.lerp(
          c.hairline,
          Colors.white.withValues(alpha: lightInk ? .28 : .55),
          1.0 - t,
        )!,
        width: 0.75,
      ),
      boxShadow: [
        BoxShadow(
          color: Colors.black.withValues(
            alpha: c.dark ? (.16 + .14 * (1.0 - t)) : (.04 + .06 * (1.0 - t)),
          ),
          blurRadius: 8,
          spreadRadius: -2,
          offset: const Offset(0, 2),
        ),
      ],
    );
  }

  @override
  Widget build(BuildContext context) {
    final c = SingboardColors.of(context);
    final pad = MediaQuery.paddingOf(context);
    final gutter = panelGutter(context);
    final bodyTitle = titleWidget ??
        Text(
          title ?? '',
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: TextStyle(
            fontSize: 15,
            fontWeight: FontWeight.w600,
            letterSpacing: -0.2,
            color: c.ink,
          ),
        );
    return Padding(
      padding: EdgeInsets.only(
        top: pad.top,
        left: gutter + pad.left,
        right: gutter + pad.right,
      ),
      child: SizedBox(
        height: 52,
        child: Row(
          children: [
            Tooltip(
              message: '返回',
              child: Semantics(
                button: true,
                label: '返回',
                child: _GlassPressScale(
                  child: GlassHeaderPill(
                    width: 34,
                    height: 34,
                    child: Material(
                      color: Colors.transparent,
                      child: InkWell(
                        customBorder: const CircleBorder(),
                        onTap: onBack ?? () => Navigator.maybePop(context),
                        child: SizedBox.square(
                          dimension: 34,
                          child: Center(
                            child: PanelIcon('back', size: 15, color: c.ink),
                          ),
                        ),
                      ),
                    ),
                  ),
                ),
              ),
            ),
            const SizedBox(width: 8),
            Expanded(
              child: Align(
                alignment: centerTitle ? Alignment.center : Alignment.centerLeft,
                child: GlassHeaderPill(
                  height: 34,
                  padding: const EdgeInsets.symmetric(horizontal: 13),
                  child: bodyTitle,
                ),
              ),
            ),
            if (trailing != null) ...[
              const SizedBox(width: 8),
              trailing!,
            ],
          ],
        ),
      ),
    );
  }
}

class GlassStickyBar extends StatelessWidget {
  final bool pinned;
  final Widget child;

  const GlassStickyBar({
    super.key,
    required this.pinned,
    required this.child,
  });

  @override
  Widget build(BuildContext context) {
    final c = SingboardColors.of(context);
    final scope = GlassScope.of(context);
    final t = scope.tint.clamp(0.0, 1.0);
    final pad = MediaQuery.paddingOf(context);
    final gutter = panelGutter(context);
    final blur = pinned ? _glassFloatingBlurSigma(t) : 0.0;
    final bar = Container(
      alignment: Alignment.center,
      padding: EdgeInsets.only(
        left: gutter + pad.left,
        right: gutter + pad.right,
      ),
      decoration: BoxDecoration(
        color: pinned
            ? c.floatingGlassRgb.withValues(
                alpha: scope.floatingAlpha(c.dark),
              )
            : Colors.transparent,
        image: pinned ? scope.grain : null,
        border: pinned
            ? Border(
                bottom: BorderSide(
                  color: (c.dark ? Colors.white : Colors.black).withValues(
                    alpha: c.dark ? 0.14 : 0.07,
                  ),
                  width: 0.65,
                ),
              )
            : null,
      ),
      child: child,
    );
    if (blur > 0) {
      return ClipRect(
        child: _GlassFilter(
          blur: blur,
          radius: 0,
          rim: 14,
          amount: 8,
          spread: 0.045,
          specular: 0.55,
          child: bar,
        ),
      );
    }
    return bar;
  }
}

class GlassBackdropHeading extends StatelessWidget {
  final String text;
  final TextStyle style;
  final int? maxLines;
  final TextOverflow? overflow;

  const GlassBackdropHeading(
    this.text, {
    super.key,
    required this.style,
    this.maxLines,
    this.overflow,
  });

  @override
  Widget build(BuildContext context) {
    final c = SingboardColors.of(context);
    final scope = GlassScope.of(context);
    final ink = scope.backdropHeaderInk(c);
    final label = Text(
      text,
      maxLines: maxLines,
      overflow: overflow,
      style: style.copyWith(color: ink),
    );
    if (!scope.hasWallpaper) return label;
    final light = !c.usesLightInk;
    return CustomPaint(painter: _BackdropScrimPainter(light), child: label);
  }
}

class GlassBackdropPill extends StatelessWidget {
  final String text;
  final TextStyle style;
  final bool muted;
  final Color? colorOverride;
  final EdgeInsetsGeometry padding;
  final int? maxLines;
  final TextOverflow? overflow;
  final TextAlign? textAlign;

  const GlassBackdropPill(
    this.text, {
    super.key,
    required this.style,
    this.muted = false,
    this.colorOverride,
    this.padding = const EdgeInsets.symmetric(horizontal: 10, vertical: 3),
    this.maxLines,
    this.overflow,
    this.textAlign,
  });

  @override
  Widget build(BuildContext context) {
    final c = SingboardColors.of(context);
    final scope = GlassScope.of(context);
    if (!scope.hasWallpaper) {
      return Text(
        text,
        maxLines: maxLines,
        overflow: overflow,
        textAlign: textAlign,
        style: style.copyWith(
          color: colorOverride ?? (muted ? c.muted : c.ink),
          shadows: null,
        ),
      );
    }
    final t = scope.tint.clamp(0.0, 1.0);
    final darkPill = c.dark;
    final lightOnLight = !c.dark && c.usesLightInk;
    var alpha = lightOnLight
        ? (0.22 + 0.20 * t + 0.34 * t * t + (scope.busyBackdrop ? 0.05 * (1.0 - 0.5 * t) : 0.0))
            .clamp(0.22, 0.80)
        : math.max(0.48 + 0.24 * t, darkPill ? 0.56 : 0.60);
    if (!lightOnLight) {
      if (scope.contrastingBackdrop) {
        alpha = math.max(alpha, 0.72);
      } else if (scope.busyBackdrop) {
        alpha = math.max(alpha, 0.66);
      }
    }
    final fill = (darkPill
            ? const Color(0xFF10141F)
            : lightOnLight
            ? const Color(0xFF101420)
            : Colors.white)
        .withValues(alpha: alpha);
    final rim = Colors.white.withValues(
      alpha: darkPill ? 0.22 : (lightOnLight ? 0.36 : 0.55),
    );
    final ink = colorOverride ?? (muted ? c.muted : c.ink);
    final shape = BorderRadius.circular(999);
    final box = Container(
      padding: padding,
      decoration: BoxDecoration(
        color: fill,
        borderRadius: shape,
        border: Border.all(color: rim, width: 0.75),
      ),
      child: Text(
        text,
        maxLines: maxLines,
        overflow: overflow,
        textAlign: textAlign,
        style: style.copyWith(
          color: ink,
          shadows: lightOnLight
              ? const [
                  Shadow(
                    color: Color(0x7D000000),
                    offset: Offset(0, 1),
                    blurRadius: 4.5,
                  ),
                ]
              : const [],
        ),
      ),
    );
    final wallpaper = scope.blurredWallpaper;
    return DecoratedBox(
      decoration: BoxDecoration(
        borderRadius: shape,
        boxShadow: [
          BoxShadow(
            color: Colors.black.withValues(alpha: c.dark ? 0.28 : 0.08),
            blurRadius: 8,
            spreadRadius: -2,
            offset: const Offset(0, 2),
          ),
        ],
      ),
      child: wallpaper != null
          ? _WallpaperGlass(
              image: wallpaper,
              radius: 999,
              tint: t,
              refract: false,
              child: box,
            )
          : box,
    );
  }
}

class SettingsSectionHeader extends StatelessWidget {
  final String title;
  final bool first;
  const SettingsSectionHeader(this.title, {super.key, this.first = false});

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: EdgeInsets.fromLTRB(4, first ? 0 : 24, 4, 8),
      child: Align(
        alignment: Alignment.centerLeft,
        child: GlassBackdropPill(
          title,
          muted: true,
          style: const TextStyle(fontSize: 12, fontWeight: FontWeight.w600),
        ),
      ),
    );
  }
}

class SettingsRow extends StatelessWidget {
  final String title;
  final String? subtitle;
  final Widget trailing;
  final VoidCallback? onTap;
  final bool inline;

  const SettingsRow({
    super.key,
    required this.title,
    this.subtitle,
    required this.trailing,
    this.onTap,
    this.inline = false,
  });

  @override
  Widget build(BuildContext context) {
    final c = SingboardColors.of(context);
    final copy = Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        Text(
          title,
          style: TextStyle(
            fontSize: 13,
            fontWeight: FontWeight.w500,
            color: c.ink,
          ),
        ),
        if (subtitle != null && subtitle!.isNotEmpty)
          Padding(
            padding: const EdgeInsets.only(top: 2),
            child: Text(
              subtitle!,
              style: TextStyle(fontSize: 12, height: 1.45, color: c.muted),
            ),
          ),
      ],
    );
    final row = LayoutBuilder(
      builder: (context, bounds) {
        final stack = !inline && bounds.maxWidth <= 560;
        return Container(
          constraints: const BoxConstraints(minHeight: 56),
          padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
          child: stack
              ? Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [copy, const SizedBox(height: 10), trailing],
                )
              : Row(
                  children: [
                    Expanded(child: copy),
                    const SizedBox(width: 16),
                    if (inline)
                      trailing
                    else
                      ConstrainedBox(
                        constraints: const BoxConstraints(maxWidth: 300),
                        child: trailing,
                      ),
                  ],
                ),
        );
      },
    );
    return onTap == null ? row : InkWell(onTap: onTap, child: row);
  }
}

class PlaybackIcon extends StatelessWidget {
  final bool paused;
  final bool topology;
  final Color color;

  const PlaybackIcon({
    super.key,
    required this.paused,
    required this.color,
    this.topology = false,
  });

  @override
  Widget build(BuildContext context) {
    final size = topology ? 14.0 : 16.0;
    return Semantics(
      button: true,
      label: paused ? '继续刷新' : '暂停刷新',
      child: Center(
        child: CustomPaint(
          size: Size.square(size),
          painter: _PlaybackPainter(paused, topology, color),
        ),
      ),
    );
  }
}

class _PlaybackPainter extends CustomPainter {
  final bool paused;
  final bool topology;
  final Color color;

  const _PlaybackPainter(this.paused, this.topology, this.color);

  @override
  void paint(Canvas canvas, Size size) {
    final viewBox = topology ? 24.0 : 16.0;
    final paint = Paint()..color = color;
    canvas.save();
    canvas.scale(size.width / viewBox, size.height / viewBox);
    if (paused) {
      final path = Path();
      if (topology) {
        path
          ..moveTo(7, 5.65)
          ..relativeCubicTo(0, -.86, .92, -1.4, 1.67, -.99)
          ..relativeLineTo(10.4, 6.35)
          ..relativeArcToPoint(const Offset(0, 1.97), radius: const Radius.circular(1.13))
          ..lineTo(8.67, 19.34)
          ..arcToPoint(const Offset(7, 18.35), radius: const Radius.circular(1.13))
          ..close();
      } else {
        path
          ..moveTo(5, 3.4)
          ..relativeLineTo(0, 9.2)
          ..relativeArcToPoint(const Offset(1.06, .6), radius: const Radius.circular(.7), clockwise: false)
          ..relativeLineTo(7.4, -4.6)
          ..relativeArcToPoint(const Offset(0, -1.2), radius: const Radius.circular(.7), clockwise: false)
          ..relativeLineTo(-7.4, -4.6)
          ..arcToPoint(const Offset(5, 3.4), radius: const Radius.circular(.7), clockwise: false)
          ..close();
      }
      canvas.drawPath(path, paint);
    } else if (topology) {
      paint.strokeWidth = 2;
      paint.strokeCap = StrokeCap.round;
      for (final x in [9.0, 15.0]) {
        canvas.drawLine(Offset(x, 5.5), Offset(x, 18.5), paint);
      }
    } else {
      for (final x in [4.0, 9.4]) {
        canvas.drawRRect(
          RRect.fromRectAndRadius(Rect.fromLTWH(x, 3, 2.6, 10), const Radius.circular(.8)),
          paint,
        );
      }
    }
    canvas.restore();
  }

  @override
  bool shouldRepaint(_PlaybackPainter old) =>
      paused != old.paused || topology != old.topology || color != old.color;
}

class TrafficWavePainter extends CustomPainter {
  final List<int> downSamples;
  final List<int> upSamples;
  final bool live;
  final Color ink;

  const TrafficWavePainter({
    required this.downSamples,
    required this.upSamples,
    required this.live,
    required this.ink,
  });

  @override
  void paint(Canvas canvas, Size size) {
    final axisY = size.height * 0.62;
    canvas.saveLayer(Offset.zero & size, Paint());
    final drawn = live && downSamples.length >= 2 && upSamples.length >= 2;
    Offset? head;
    if (drawn) {
      final down = _sparkLine(
        downSamples,
        size,
        axisY,
        size.height * 0.58,
        32768,
      );
      final up = _sparkLine(upSamples, size, axisY, -size.height * 0.35, 32768);
      for (final (curve, top, bottom) in [
        (down, 0.16, 0.03),
        (up, 0.02, 0.08),
      ]) {
        final bounds = curve.$2.getBounds();
        if (bounds.height > 0) {
          canvas.drawPath(
            curve.$2,
            Paint()
              ..shader = ui.Gradient.linear(
                bounds.topCenter,
                bounds.bottomCenter,
                [ink.withValues(alpha: top), ink.withValues(alpha: bottom)],
              ),
          );
        }
      }
      canvas.drawLine(
        Offset(0, axisY),
        Offset(size.width, axisY),
        Paint()..color = ink.withValues(alpha: 0.12),
      );
      for (final (curve, alpha, width) in [
        (down, 0.55, 1.5),
        (up, 0.30, 1.25),
      ]) {
        canvas.drawPath(
          curve.$1,
          Paint()
            ..color = ink.withValues(alpha: alpha)
            ..style = PaintingStyle.stroke
            ..strokeWidth = width
            ..strokeJoin = StrokeJoin.round,
        );
      }
      head = down.$3;
    } else {
      final brush = Paint()
        ..color = ink.withValues(alpha: 0.18)
        ..strokeWidth = 1.25;
      for (double x = 0; x < size.width; x += 8) {
        canvas.drawLine(
          Offset(x, axisY),
          Offset(math.min(x + 3, size.width), axisY),
          brush,
        );
      }
    }
    canvas.drawRect(
      Offset.zero & size,
      Paint()
        ..blendMode = BlendMode.dstIn
        ..shader = ui.Gradient.linear(
          Offset.zero,
          Offset(size.width * 0.12, 0),
          [Colors.transparent, Colors.white],
        ),
    );
    canvas.restore();
    if (head != null)
      canvas.drawCircle(head, 3, Paint()..color = ink.withValues(alpha: 0.75));
  }

  @override
  bool shouldRepaint(TrafficWavePainter old) =>
      old.downSamples != downSamples ||
      old.upSamples != upSamples ||
      old.live != live ||
      old.ink != ink;
}

class MiniSparkPainter extends CustomPainter {
  final List<int> samples;
  final int floor;
  final Color color;

  const MiniSparkPainter({
    required this.samples,
    required this.floor,
    required this.color,
  });

  @override
  void paint(Canvas canvas, Size size) {
    if (samples.length < 2) return;
    final strokeBase = math.max(1.0, size.height - 2.0);
    final extent = math.max(1.0, size.height - 6.0);
    final curve = _sparkLine(
      samples,
      size,
      strokeBase,
      extent,
      floor,
      areaBase: size.height,
    );
    canvas.drawPath(curve.$2, Paint()..color = color.withValues(alpha: 0.05));
    canvas.drawPath(
      curve.$1,
      Paint()
        ..color = color.withValues(alpha: 0.38)
        ..style = PaintingStyle.stroke
        ..strokeWidth = 1.25
        ..strokeJoin = StrokeJoin.round,
    );
  }

  @override
  bool shouldRepaint(MiniSparkPainter old) =>
      old.samples != samples || old.color != color || old.floor != floor;
}

(Path, Path, Offset) _sparkLine(
  List<int> samples,
  Size size,
  double base,
  double extent,
  int floor, {
  double? areaBase,
}) {
  final peak = math.max(floor, samples.reduce(math.max));
  final fillBase = areaBase ?? base;
  Offset at(int i) => Offset(
    (60 - samples.length + i) * size.width / 59,
    base - extent * samples[i] / peak,
  );
  final first = at(0);
  final line = Path()..moveTo(first.dx, first.dy);
  var previous = first;
  for (var i = 1; i < samples.length; i++) {
    final next = at(i);
    final mid = (previous.dx + next.dx) / 2;
    line.cubicTo(mid, previous.dy, mid, next.dy, next.dx, next.dy);
    previous = next;
  }
  final area = Path.from(line)
    ..lineTo(previous.dx, fillBase)
    ..lineTo(first.dx, fillBase)
    ..close();
  return (line, area, previous);
}

(String, String) _quantityParts(num value, List<String> units, int precision) {
  var number = math.max(0, value).toDouble();
  var unit = 0;
  while (number >= 1024 && unit + 1 < units.length) {
    number /= 1024;
    unit++;
  }
  final text = number
      .toStringAsFixed(precision)
      .replaceFirst(RegExp(r'\.?0+$'), '');
  return (text.isEmpty ? '0' : text, units[unit]);
}

String formatBytes(num value) {
  final (number, unit) = formatBytesParts(value);
  return '$number $unit';
}

(String, String) formatSpeedParts(int bytes) =>
    _quantityParts(bytes, const ['B/s', 'KB/s', 'MB/s', 'GB/s'], 1);

(String, String) formatBytesParts(num value) =>
    _quantityParts(value, const ['B', 'KB', 'MB', 'GB', 'TB'], 2);

String maskIp(String ip) => ip.replaceAll(RegExp(r'[0-9a-fA-F]'), '•');
