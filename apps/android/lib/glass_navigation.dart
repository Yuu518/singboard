part of 'glass_ui.dart';

class _GlassSpring {
  double value, target, velocity = 0;
  final double damping, stiffness, threshold;
  _GlassSpring(this.value, this.damping, this.stiffness, [this.threshold = .001])
    : target = value;

  bool get settled =>
      (value - target).abs() < threshold && velocity.abs() < threshold * 10;

  void snap() {
    value = target;
    velocity = 0;
  }

  void step(double dt) {
    if (settled) {
      snap();
      return;
    }
    final resistance = 2 * damping * math.sqrt(stiffness);
    while (dt > 0) {
      final h = math.min(1 / 240, dt);
      velocity += (-stiffness * (value - target) - resistance * velocity) * h;
      value += velocity * h;
      dt -= h;
    }
  }
}

class GlassBottomNavItem {
  final String icon, label;
  const GlassBottomNavItem(this.icon, this.label);
}

class GlassBottomNav extends StatefulWidget {
  static const double barHeight = 62.0;
  static const double barRadius = 31.0;

  static double bottomGapOf(BuildContext context) =>
      math.max(12.0, MediaQuery.viewPaddingOf(context).bottom + 2.0);

  static double clearanceOf(BuildContext context) =>
      barHeight + bottomGapOf(context) + 20.0;

  final List<GlassBottomNavItem> items;
  final int index;
  final ValueChanged<int> onChanged;
  final ValueListenable<double?>? pageProgress;
  const GlassBottomNav({
    super.key,
    required this.items,
    required this.index,
    required this.onChanged,
    this.pageProgress,
  });

  @override
  State<GlassBottomNav> createState() => _GlassBottomNavState();
}

class _GlassBottomNavState extends State<GlassBottomNav>
    with SingleTickerProviderStateMixin {
  late final _position = _GlassSpring(widget.index.toDouble(), .88, 650);
  final _press = _GlassSpring(0, .84, 580),
      _scaleX = _GlassSpring(1, .62, 260),
      _scaleY = _GlassSpring(1, .68, 260),
      _speed = _GlassSpring(0, .55, 300, .01),
      _offset = _GlassSpring(0, .92, 320, .5),
      _glow = _GlassSpring(0, .58, 300);
  late List<_GlassSpring> _bounces = List.generate(
    widget.items.length,
    (_) => _GlassSpring(0, .52, 420),
  );
  late final _springs = [
    _position,
    _press,
    _scaleX,
    _scaleY,
    _speed,
    _offset,
    _glow,
  ];
  late final Ticker _ticker = createTicker(_tick);
  Duration _last = Duration.zero;
  int? _pointer, _focused, _lastHapticTab;
  double _travel = 0;
  bool _releasing = false;
  double? _externalPage;

  @override
  void initState() {
    super.initState();
    widget.pageProgress?.addListener(_onPageProgress);
  }

  void _triggerBounce(int index, double impulse) {
    if (!mounted || MediaQuery.disableAnimationsOf(context)) return;
    if (index < 0 || index >= _bounces.length) return;
    _bounces[index].velocity = impulse;
    _animate();
  }

  void _onPageProgress() {
    if (!mounted || _pointer != null) return;
    final p = widget.pageProgress?.value;
    if (p != null) {
      final clamped = p.clamp(0.0, (widget.items.length - 1).toDouble());
      final still = MediaQuery.disableAnimationsOf(context);
      _externalPage = clamped;
      _releasing = false;
      _position.target = clamped;
      _press.target = still ? 0 : .62;
      _glow.target = still ? 0 : .60;
      _scaleX.target = still ? 1 : 1.12;
      _scaleY.target = still ? 1 : 1.18;
      _animate();
    } else if (_externalPage != null) {
      _externalPage = null;
      _position.target = widget.index.toDouble();
      _press.target = 0;
      _glow.target = 0;
      _scaleX.target = _scaleY.target = 1;
      _animate();
    }
  }

  void _animate() {
    if (!_ticker.isActive) {
      _last = Duration.zero;
      _ticker.start();
    }
  }

  void _tick(Duration elapsed) {
    final dt = ((elapsed - _last).inMicroseconds / 1e6).clamp(.001, .05);
    _last = elapsed;
    final prior = _position.value;
    final still = MediaQuery.disableAnimationsOf(context);
    _position.step(dt);
    _speed.target =
        !still && (_pointer != null || _releasing || _externalPage != null)
        ? (_position.value - prior) / dt / math.max(1, widget.items.length - 1)
        : 0;
    if (_releasing &&
        (_position.value - _position.target).abs() <
            math.max(1, widget.items.length - 1) * .025) {
      _releasing = false;
      _press.target = 0;
      _scaleX.target = _scaleY.target = 1;
    }
    for (final spring in _springs) {
      if (still) {
        spring.snap();
      } else if (spring != _position) {
        spring.step(dt);
      }
    }
    for (final bounce in _bounces) {
      if (still) {
        bounce.snap();
      } else {
        bounce.step(dt);
      }
    }
    setState(() {});
    if (!_releasing &&
        _externalPage == null &&
        _springs.every((spring) => spring.settled) &&
        _bounces.every((bounce) => bounce.settled)) {
      _ticker.stop();
    }
  }

  @override
  void didUpdateWidget(GlassBottomNav old) {
    super.didUpdateWidget(old);
    if (old.items.length != widget.items.length) {
      _bounces = List.generate(
        widget.items.length,
        (_) => _GlassSpring(0, .52, 420),
      );
    }
    if (old.pageProgress != widget.pageProgress) {
      old.pageProgress?.removeListener(_onPageProgress);
      widget.pageProgress?.addListener(_onPageProgress);
    }
    if (old.index != widget.index && _pointer == null && _externalPage == null) {
      _position.target = widget.index.toDouble();
      _triggerBounce(widget.index, 6.5);
      _animate();
    }
  }

  void _finish(int pointer, bool commit) {
    if (pointer != _pointer) return;
    _pointer = null;
    final target = commit
        ? _position.target.round().clamp(0, widget.items.length - 1)
        : widget.index;
    if (commit && target != _lastHapticTab) {
      HapticFeedback.selectionClick();
    }
    _lastHapticTab = null;
    _position.target = target.toDouble();
    _offset.target = _glow.target = 0;
    _releasing = true;
    if (commit) {
      _triggerBounce(target, 7.2);
    }
    if (commit && (widget.index != target || _travel < 8)) {
      widget.onChanged(target);
    }
    _animate();
  }

  @override
  void dispose() {
    widget.pageProgress?.removeListener(_onPageProgress);
    _ticker.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final c = SingboardColors.of(context), scope = GlassScope.of(context);
    final inset = MediaQuery.viewPaddingOf(context);
    final margin = MediaQuery.sizeOf(context).width < 360
        ? 14.0
        : (widget.items.length <= 5 ? 20.0 : 24.0);
    final barSurface = Color.alphaBlend(
      c.floatingGlassRgb.withValues(alpha: scope.floatingAlpha(c.dark)),
      Colors.white.withValues(alpha: .11 * scope.darkMix),
    );
    final navSel = scope.bottomNavSelectionStyle(c, barSurface: barSurface);
    const barH = GlassBottomNav.barHeight;
    const barR = GlassBottomNav.barRadius;
    const innerH = barH - 8.0;

    final inactiveInk = c.ink.withValues(alpha: c.dark ? .92 : .90);

    Widget row(bool accent) => Padding(
      padding: const EdgeInsets.all(4),
      child: Row(
        children: [
          for (var i = 0; i < widget.items.length; i++)
            Expanded(
              child: Column(
                mainAxisAlignment: MainAxisAlignment.center,
                children: [
                  Transform.scale(
                    scale: 1.0 +
                        (i < _bounces.length ? _bounces[i].value * .10 : 0.0),
                    child: PanelIcon(
                      widget.items[i].icon,
                      size: 22.5,
                      color: accent ? navSel.ink : inactiveInk,
                    ),
                  ),
                  const SizedBox(height: 2.5),
                  Text(
                    widget.items[i].label,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontSize: 10.5,
                      height: 1.15,
                      letterSpacing: -0.1,
                      color: accent ? navSel.ink : inactiveInk,
                      fontWeight: accent ? FontWeight.w600 : FontWeight.w500,
                    ),
                  ),
                ],
              ),
            ),
        ],
      ),
    );

    return Padding(
      padding: EdgeInsets.fromLTRB(
        margin + inset.left,
        0,
        margin + inset.right,
        GlassBottomNav.bottomGapOf(context),
      ),
      child: Align(
        heightFactor: 1,
        alignment: Alignment.bottomCenter,
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 460),
          child: LayoutBuilder(
            builder: (_, constraints) {
              final width = constraints.maxWidth,
                  tabWidth = (width - 8) / math.max(1, widget.items.length);
              final press = _press.value.clamp(0.0, 1.0);
              final velocity = _speed.value;
              final flow = velocity / (3.5 + velocity.abs()) * press;
              final stretch = 1.0 + 0.24 * flow.abs();
              final sx = _scaleX.value * stretch;
              final sy = _scaleY.value / stretch;
              final pillW = tabWidth * sx;
              final pillH = innerH * sy;
              final rawCx = 4 + (_position.value + .5 - .065 * flow) * tabWidth;
              final overhang = 5.5 * press;
              final minCx = 4 + pillW * .5 - overhang;
              final maxCx = width - 4 - pillW * .5 + overhang;
              final centerX = minCx <= maxCx
                  ? rawCx.clamp(minCx, maxCx)
                  : width * .5;
              final box = Rect.fromCenter(
                center: Offset(centerX, barH * .5),
                width: pillW,
                height: pillH,
              );
              final pill = RRect.fromRectAndRadius(
                box,
                const Radius.circular(99),
              );
              final drift = (_offset.value / math.max(1.0, width)).clamp(
                -1.0,
                1.0,
              );
              final lightShift =
                  (2 * box.center.dx / math.max(1.0, width) - 1 + .32 * flow)
                      .clamp(-1.0, 1.0);
              final pillSurface = ColoredBox(
                color: Color.lerp(
                  navSel.bg,
                  Colors.white.withValues(alpha: c.dark ? .04 : .07),
                  press,
                )!,
                child: DecoratedBox(
                  decoration: BoxDecoration(
                    gradient: LinearGradient(
                      begin: Alignment.topCenter,
                      end: Alignment.bottomCenter,
                      colors: [
                        Colors.white.withValues(
                          alpha: (c.dark ? .025 : .055) * (1 - press),
                        ),
                        Colors.transparent,
                        Colors.black.withValues(alpha: .04 * (1 - press)),
                      ],
                      stops: const [0, .36, 1],
                    ),
                  ),
                ),
              );

              return Listener(
                behavior: HitTestBehavior.opaque,
                onPointerDown: (e) {
                  if (_pointer != null) return;
                  _pointer = e.pointer;
                  _externalPage = null;
                  _travel = 0;
                  _releasing = false;
                  final hit = ((e.localPosition.dx - 4) / tabWidth)
                      .floor()
                      .clamp(0, widget.items.length - 1);
                  _lastHapticTab = hit;
                  if (hit != widget.index) {
                    HapticFeedback.selectionClick();
                  }
                  _position.target = hit.toDouble();
                  final still = MediaQuery.disableAnimationsOf(context);
                  _scaleX.target = still ? 1.0 : 1.24;
                  _scaleY.target = still ? 1.0 : 1.32;
                  _glow.target = _press.target = 1;
                  _animate();
                },
                onPointerMove: (e) {
                  if (e.pointer != _pointer) return;
                  final dx = e.delta.dx;
                  _travel += dx.abs();
                  _position.target = (_position.target + dx / tabWidth).clamp(
                    0.0,
                    (widget.items.length - 1).toDouble(),
                  );
                  final snapped = _position.target.round().clamp(
                    0,
                    widget.items.length - 1,
                  );
                  if (snapped != _lastHapticTab) {
                    _lastHapticTab = snapped;
                    HapticFeedback.selectionClick();
                    _triggerBounce(snapped, 5.5);
                  }
                  _offset.target = _offset.value + dx;
                  _offset.snap();
                  _animate();
                },
                onPointerUp: (e) => _finish(e.pointer, true),
                onPointerCancel: (e) => _finish(e.pointer, false),
                child: Transform.translate(
                  offset: Offset(
                    3.5 * drift.sign * (1 - math.pow(1 - drift.abs(), 2)),
                    0,
                  ),
                  child: Transform.scale(
                    scale: 1 + 0.015 * press,
                    child: SizedBox(
                      height: barH,
                      child: Stack(
                        clipBehavior: Clip.none,
                        children: [
                          Positioned.fill(
                            child: CustomPaint(
                              painter: _GlassOuterShadow(
                                radius: barR,
                                dark: c.dark,
                                blurRadius: c.dark ? 24 : 22,
                                spreadRadius: c.dark ? -5 : -2,
                                offset: Offset(0, c.dark ? 7 : 4),
                                alpha: c.dark ? 0.50 : 0.11,
                              ),
                              child: ClipRRect(
                                borderRadius: BorderRadius.circular(barR),
                                child: _GlassFilter(
                                  blur: _glassFloatingBlurSigma(scope.tint),
                                  radius: barR,
                                  rim: 16,
                                  amount: 9.6,
                                  spread: 0.055,
                                  depth: 0.28,
                                  contrast: 0.38,
                                  lightShift: lightShift,
                                  child: CustomPaint(
                                    foregroundPainter: _GlassRimPainter(
                                      radius: barR,
                                      dark: c.dark,
                                      darkMix: scope.darkMix,
                                      floating: true,
                                      specular: _glassOptics(scope.tint).specular,
                                      lightShift: lightShift,
                                    ),
                                    child: Stack(
                                      fit: StackFit.expand,
                                      children: [
                                        DecoratedBox(
                                          decoration: BoxDecoration(
                                            color: barSurface,
                                            image: scope.grain,
                                            borderRadius: BorderRadius.circular(
                                              barR,
                                            ),
                                          ),
                                        ),
                                        if (_glow.value > .001)
                                          DecoratedBox(
                                            decoration: BoxDecoration(
                                              gradient: RadialGradient(
                                                center: Alignment(
                                                  lightShift,
                                                  0,
                                                ),
                                                radius: 1.15,
                                                colors: [
                                                  Colors.white.withValues(
                                                    alpha: (.14 * _glow.value)
                                                        .clamp(0, 1),
                                                  ),
                                                  Colors.transparent,
                                                ],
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
                          Positioned.fill(
                            child: ExcludeSemantics(
                              child: ClipPath(
                                clipper: _NavPillClip(pill, outside: true),
                                child: row(false),
                              ),
                            ),
                          ),
                          Positioned.fromRect(
                            rect: box,
                            child: CustomPaint(
                              painter: press > 0.01
                                  ? _GlassOuterShadow(
                                      radius: 99,
                                      dark: c.dark,
                                      opacity: press,
                                      blurRadius: 20 * press,
                                      spreadRadius: -4 * press,
                                      offset: Offset(0, 6 * press),
                                      alpha: c.dark ? 0.48 : 0.16,
                                    )
                                  : null,
                              child: ClipRRect(
                                borderRadius: BorderRadius.circular(99),
                                child: Stack(
                                  clipBehavior: Clip.none,
                                  children: [
                                    Positioned.fill(child: pillSurface),
                                    Positioned(
                                      left: -box.left,
                                      top: -box.top,
                                      width: width,
                                      height: barH,
                                      child: ExcludeSemantics(
                                        child: Transform.scale(
                                          scale: 1.0 + 0.035 * press,
                                          origin: Offset(
                                            box.center.dx - width * .5,
                                            box.center.dy - barH * .5,
                                          ),
                                          child: row(true),
                                        ),
                                      ),
                                    ),
                                    if (press > 0.005)
                                      Positioned.fill(
                                        child: IgnorePointer(
                                          child: _GlassFilter(
                                            blur: 0,
                                            opacity: press,
                                            radius: 99,
                                            rim: 19,
                                            amount: 11.2 * press,
                                            spread: 0.105 * press,
                                            depth: 1.0 * press,
                                            specular: 0.95 * press,
                                            lightShift: lightShift,
                                            child: DecoratedBox(
                                              decoration: BoxDecoration(
                                                borderRadius:
                                                    BorderRadius.circular(99),
                                                gradient: LinearGradient(
                                                  begin: Alignment(
                                                    -0.8 + lightShift * 0.3,
                                                    -1.0,
                                                  ),
                                                  end: Alignment(
                                                    0.8 + lightShift * 0.3,
                                                    1.0,
                                                  ),
                                                  colors: [
                                                    Colors.white.withValues(
                                                      alpha:
                                                          (c.dark ? .06 : .11) *
                                                          press,
                                                    ),
                                                    Colors.transparent,
                                                    Colors.white.withValues(
                                                      alpha:
                                                          (c.dark ? .03 : .06) *
                                                          press,
                                                    ),
                                                  ],
                                                  stops: const [0.0, 0.52, 1.0],
                                                ),
                                              ),
                                            ),
                                          ),
                                        ),
                                      ),
                                    if (press > 0.005)
                                      Positioned.fill(
                                        child: IgnorePointer(
                                          child: CustomPaint(
                                            painter: _GlassRimPainter(
                                              radius: 99,
                                              dark: c.dark,
                                              darkMix: scope.darkMix,
                                              floating: true,
                                              opacity: press,
                                              specular: press,
                                              borderColor: Colors.white
                                                  .withValues(
                                                    alpha: c.dark ? .18 : .26,
                                                  ),
                                              lightShift: lightShift,
                                            ),
                                          ),
                                        ),
                                      ),
                                  ],
                                ),
                              ),
                            ),
                          ),
                          Positioned.fill(
                            child: Padding(
                              padding: const EdgeInsets.all(4),
                              child: Row(
                                children: [
                                  for (
                                    var i = 0;
                                    i < widget.items.length;
                                    i++
                                  )
                                    Expanded(
                                      child: Semantics(
                                        button: true,
                                        selected: i == widget.index,
                                        label: widget.items[i].label,
                                        onTap: () => widget.onChanged(i),
                                        child: FocusableActionDetector(
                                          onShowFocusHighlight: (focus) =>
                                              setState(
                                                () => _focused = focus
                                                    ? i
                                                    : _focused == i
                                                    ? null
                                                    : _focused,
                                              ),
                                          actions: {
                                            ActivateIntent:
                                                CallbackAction<ActivateIntent>(
                                                  onInvoke: (_) {
                                                    widget.onChanged(i);
                                                    return null;
                                                  },
                                                ),
                                          },
                                          child: Container(
                                            decoration: BoxDecoration(
                                              borderRadius:
                                                  BorderRadius.circular(99),
                                              border: _focused == i
                                                  ? Border.all(
                                                      color: c.primary,
                                                      width: 2,
                                                    )
                                                  : null,
                                            ),
                                          ),
                                        ),
                                      ),
                                    ),
                                ],
                              ),
                            ),
                          ),
                        ],
                      ),
                    ),
                  ),
                ),
              );
            },
          ),
        ),
      ),
    );
  }
}

class _NavPillClip extends CustomClipper<Path> {
  final RRect pill;
  final bool outside;
  const _NavPillClip(this.pill, {this.outside = false});
  @override
  Path getClip(Size size) {
    if (outside) {
      return Path.combine(
        PathOperation.difference,
        Path()..addRect(Offset.zero & size),
        Path()..addRRect(pill),
      );
    }
    return Path()..addRRect(pill);
  }

  @override
  bool shouldReclip(_NavPillClip old) =>
      old.pill != pill || old.outside != outside;
}
