part of 'glass_ui.dart';

(double, double, double) _nightToneMap(double r, double g, double b) {
  final l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
  final safeL = math.max(l, 0.0001);
  final targetL = l * (0.94 / (1.0 + 0.52 * math.pow(safeL, 1.25).toDouble()));
  final scale = targetL / safeL;
  return (
    (r * scale).clamp(0.0, 1.0),
    (g * scale).clamp(0.0, 1.0),
    (b * scale).clamp(0.0, 1.0),
  );
}

class _BackdropToneFilter extends StatefulWidget {
  final double darkMix;
  final Widget child;
  const _BackdropToneFilter({required this.darkMix, required this.child});

  static Future<ui.FragmentProgram>? _programFuture;
  static ui.FragmentProgram? _cachedProgram;

  static Future<ui.FragmentProgram?> loadProgram() async {
    if (_cachedProgram != null) return _cachedProgram;
    try {
      final prog = await (_programFuture ??= ui.FragmentProgram.fromAsset(
        'assets/glass_backdrop.frag',
      ));
      _cachedProgram = prog;
      return prog;
    } on Exception {
      return null;
    }
  }

  @override
  State<_BackdropToneFilter> createState() => _BackdropToneFilterState();
}

class _BackdropToneFilterState extends State<_BackdropToneFilter> {
  ui.FragmentShader? _shader;
  bool _attempted = false;

  void _ensureShader() {
    if (_shader != null || _attempted) return;
    _attempted = true;
    final cached = _BackdropToneFilter._cachedProgram;
    if (cached != null) {
      _shader = cached.fragmentShader();
      return;
    }
    _BackdropToneFilter.loadProgram().then((prog) {
      if (mounted && prog != null) {
        setState(() => _shader = prog.fragmentShader());
      }
    });
  }

  @override
  void dispose() {
    _shader?.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final dm = widget.darkMix.clamp(0.0, 1.0);
    if (ui.ImageFilter.isShaderFilterSupported) {
      _ensureShader();
      final shader = _shader;
      if (shader != null) {
        shader.setFloat(2, dm);
        return ImageFiltered(
          imageFilter: ui.ImageFilter.shader(shader),
          child: widget.child,
        );
      }
    }
    double lerp(double a, double b) => a + (b - a) * dm;
    return ColorFiltered(
      colorFilter: ColorFilter.matrix([
        lerp(0.91, 0.68), 0.0, 0.0, 0, lerp(22.95, 0.0),
        0.0, lerp(0.91, 0.68), 0.0, 0, lerp(22.95, 0.0),
        0.0, 0.0, lerp(0.91, 0.68), 0, lerp(22.95, 0.0),
        0, 0, 0, 1, 0,
      ]),
      child: widget.child,
    );
  }
}

class GlassEnvironment extends StatefulWidget {
  final double tint;
  final String? wallpaperPath;
  final int wallpaperRevision;
  final Widget child;
  const GlassEnvironment({
    super.key,
    required this.tint,
    required this.wallpaperPath,
    required this.wallpaperRevision,
    required this.child,
  });

  @override
  State<GlassEnvironment> createState() => _GlassEnvironmentState();
}

class _GlassEnvironmentState extends State<GlassEnvironment>
    with SingleTickerProviderStateMixin {
  bool _lightConflict = false, _darkConflict = false;
  bool _lightBusy = false, _darkBusy = false;
  bool? _lightInkLight, _darkInkLight;
  Color? _lightInkColor, _darkInkColor;
  Color? _lightModalInkColor, _darkModalInkColor;
  bool? _lightToneLight, _darkToneLight;
  bool? _lightHeaderToneLight, _darkHeaderToneLight;
  Color? _lightNavRgb, _darkNavRgb;
  List<int>? _sampleBytes;
  List<int>? _defaultLightSample;
  List<int>? _defaultDarkSample;
  int _sampleW = 0, _sampleH = 0;
  int _revision = 0;
  ui.Image? _sourceImage;
  ui.Image? _lightTonedImage;
  ui.Image? _darkTonedImage;
  ui.Image? _blurredImage;
  ui.Image? _prevBlurredImage;
  bool? _builtDark;
  double? _builtTint;
  Size? _builtScreen;
  Size? _auroraBakedScreen;
  bool _auroraBakeBusy = false;
  bool _blurBusy = false;
  bool _blurDirty = false;
  bool _currentDark = false;
  bool _themeInitialized = false;
  Size _currentScreen = Size.zero;
  late final AnimationController _themeAnim = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 320),
  )..addStatusListener((status) {
      if (status == AnimationStatus.completed ||
          status == AnimationStatus.dismissed) {
        if (_prevBlurredImage != null) {
          final stale = _prevBlurredImage;
          _prevBlurredImage = null;
          _disposeLater(stale);
          if (mounted) setState(() {});
        }
      }
    });

  @override
  void initState() {
    super.initState();
    _sample();
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final nextDark = Theme.of(context).brightness == Brightness.dark;
    if (!_themeInitialized) {
      _themeInitialized = true;
      _currentDark = nextDark;
      _themeAnim.value = nextDark ? 1.0 : 0.0;
    } else if (nextDark != _currentDark) {
      _currentDark = nextDark;
      final target = nextDark ? 1.0 : 0.0;
      if (MediaQuery.disableAnimationsOf(context)) {
        _themeAnim.value = target;
      } else {
        _themeAnim.animateTo(
          target,
          duration: const Duration(milliseconds: 320),
          curve: Curves.easeInOutCubic,
        );
      }
    }
    _currentScreen = MediaQuery.sizeOf(context);
    _maybeRebuildBlur();
    _maybeBakeDefaultAurora();
  }

  @override
  void didUpdateWidget(GlassEnvironment old) {
    super.didUpdateWidget(old);
    if (old.wallpaperPath != widget.wallpaperPath ||
        old.wallpaperRevision != widget.wallpaperRevision) {
      _sample();
    } else if (old.tint != widget.tint) {
      _refreshAdaptiveInk();
      _maybeRebuildBlur();
    }
  }

  @override
  void dispose() {
    _revision++;
    _themeAnim.dispose();
    _disposeLater(_sourceImage);
    _disposeLater(_lightTonedImage);
    _disposeLater(_darkTonedImage);
    _disposeLater(_blurredImage);
    _disposeLater(_prevBlurredImage);
    _sourceImage = null;
    _lightTonedImage = null;
    _darkTonedImage = null;
    _blurredImage = null;
    _prevBlurredImage = null;
    super.dispose();
  }

  void _disposeLater(ui.Image? image) {
    if (image == null) return;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      image.dispose();
    });
  }

  bool get _hasCustomWallpaper =>
      widget.wallpaperPath != null && widget.wallpaperPath!.isNotEmpty;

  void _maybeRebuildBlur() {
    if (_currentScreen.isEmpty) return;
    if (_hasCustomWallpaper && _sourceImage == null) return;
    final t = widget.tint.clamp(0.0, 1.0);
    final sizeChanged =
        _builtScreen == null ||
        (_currentScreen.width - _builtScreen!.width).abs() > 8 ||
        (_currentScreen.height - _builtScreen!.height).abs() > 8;
    if (_currentDark != _builtDark ||
        _builtTint == null ||
        (t - _builtTint!).abs() > 0.002 ||
        sizeChanged) {
      _scheduleBlur();
    }
  }

  void _scheduleBlur() {
    if (_currentScreen.isEmpty) return;
    if (_hasCustomWallpaper && _sourceImage == null) return;
    if (_blurBusy) {
      _blurDirty = true;
      return;
    }
    _blurBusy = true;
    _blurDirty = false;
    _buildBlur();
  }

  Future<void> _buildBlur() async {
    try {
      while (mounted) {
        final source = _sourceImage;
        final custom = _hasCustomWallpaper;
        final screen = _currentScreen;
        final dark = _currentDark;
        final t = widget.tint.clamp(0.0, 1.0);
        final rev = _revision;
        if (screen.isEmpty || (custom && source == null)) break;
        _blurDirty = false;
        final screenSigma = _glassBlurSigma(t);
        final int w;
        final int h;
        if (source != null) {
          final srcW = source.width;
          final srcH = source.height;
          final maxSide = screenSigma <= 3.5
              ? 1080.0
              : screenSigma <= 10.0
              ? 640.0
              : 420.0;
          final longest = math.max(srcW, srcH);
          final down = longest > maxSide ? maxSide / longest : 1.0;
          w = math.max(1, (srcW * down).round());
          h = math.max(1, (srcH * down).round());
        } else {
          final longest = math.max(screen.width, screen.height);
          final down = longest > 480.0 ? 480.0 / longest : 1.0;
          w = math.max(1, (screen.width * down).round());
          h = math.max(1, (screen.height * down).round());
        }
        final coverScale = math
            .max(screen.width / w, screen.height / h)
            .clamp(0.01, 100.0);
        final sigma = (screenSigma / coverScale).clamp(0.4, 28.0);
        final saturation = 1.24 + 0.22 * t;
        final r = 0.2126 * (1 - saturation);
        final g = 0.7152 * (1 - saturation);
        final b = 0.0722 * (1 - saturation);
        final filter = ui.ImageFilter.compose(
          outer: ColorFilter.matrix([
            r + saturation,
            g,
            b,
            0,
            0,
            r,
            g + saturation,
            b,
            0,
            0,
            r,
            g,
            b + saturation,
            0,
            0,
            0,
            0,
            0,
            1,
            0,
          ]),
          inner: ui.ImageFilter.blur(
            sigmaX: sigma,
            sigmaY: sigma,
            tileMode: ui.TileMode.clamp,
          ),
        );
        final colors = SingboardColors(dark);
        final rect = Offset.zero & Size(w.toDouble(), h.toDouble());
        ui.FragmentShader? toneShader;
        if (source != null && ui.ImageFilter.isShaderFilterSupported) {
          final prog = await _BackdropToneFilter.loadProgram();
          if (prog != null) {
            toneShader = prog.fragmentShader()..setFloat(2, dark ? 1.0 : 0.0);
          }
        }
        final recorder = ui.PictureRecorder();
        final canvas = ui.Canvas(recorder, rect);
        canvas.drawRect(rect, Paint()..color = colors.page);
        canvas.saveLayer(rect, Paint()..imageFilter = filter);
        if (source != null) {
          final srcRect =
              Offset.zero &
              Size(source.width.toDouble(), source.height.toDouble());
          canvas.drawRect(rect, Paint()..color = colors.page);
          if (toneShader != null) {
            canvas.saveLayer(
              rect,
              Paint()..imageFilter = ui.ImageFilter.shader(toneShader),
            );
            canvas.drawImageRect(
              source,
              srcRect,
              rect,
              Paint()..filterQuality = FilterQuality.medium,
            );
            canvas.restore();
          } else {
            canvas.drawImageRect(
              source,
              srcRect,
              rect,
              Paint()
                ..filterQuality = FilterQuality.medium
                ..colorFilter = dark
                    ? const ColorFilter.matrix([
                        0.68, 0, 0, 0, 0,
                        0, 0.68, 0, 0, 0,
                        0, 0, 0.68, 0, 0,
                        0, 0, 0, 1, 0,
                      ])
                    : const ColorFilter.matrix([
                        0.91, 0, 0, 0, 22.95,
                        0, 0.91, 0, 0, 22.95,
                        0, 0, 0.91, 0, 22.95,
                        0, 0, 0, 1, 0,
                      ]),
            );
          }
        } else {
          _DefaultAuroraPainter(
            dark ? 1.0 : 0.0,
            scale: w / screen.width,
          ).paint(canvas, rect.size);
        }
        canvas.restore();
        toneShader?.dispose();
        final picture = recorder.endRecording();
        ui.Image? next;
        try {
          next = await picture.toImage(w, h);
        } finally {
          picture.dispose();
        }
        if (!mounted) {
          next.dispose();
          break;
        }
        if (rev != _revision) {
          next.dispose();
          if (_blurDirty) continue;
          break;
        }
        final old = _blurredImage;
        final keepPrev = _themeAnim.isAnimating && old != null && _builtDark != dark;
        final stalePrev = keepPrev ? _prevBlurredImage : null;
        setState(() {
          if (keepPrev) {
            _prevBlurredImage = old;
          }
          _blurredImage = next;
          _builtDark = dark;
          _builtTint = t;
          _builtScreen = screen;
        });
        if (keepPrev) {
          _disposeLater(stalePrev);
        } else {
          _disposeLater(old);
        }
        if (!_blurDirty) break;
      }
    } on Exception {
      return;
    } finally {
      _blurBusy = false;
    }
  }

  Future<void> _sample() async {
    final revision = ++_revision, path = widget.wallpaperPath;
    _lightConflict = _darkConflict = false;
    _lightBusy = _darkBusy = false;
    _lightInkLight = _darkInkLight = null;
    _lightInkColor = _darkInkColor = null;
    _lightModalInkColor = _darkModalInkColor = null;
    _lightToneLight = _darkToneLight = null;
    _lightHeaderToneLight = _darkHeaderToneLight = null;
    _lightNavRgb = _darkNavRgb = null;
    _sampleBytes = null;
    _sampleW = _sampleH = 0;
    if (path == null || path.isEmpty) {
      final oldSource = _sourceImage;
      final oldLightToned = _lightTonedImage;
      final oldDarkToned = _darkTonedImage;
      final oldBlur = _blurredImage;
      _sourceImage = null;
      _lightTonedImage = null;
      _darkTonedImage = null;
      _blurredImage = null;
      _builtDark = null;
      _builtTint = null;
      _builtScreen = null;
      _auroraBakedScreen = null;
      _disposeLater(oldSource);
      _disposeLater(oldLightToned);
      _disposeLater(oldDarkToned);
      _disposeLater(oldBlur);
      _scheduleBlur();
      _maybeBakeDefaultAurora();
      await _sampleDefaultAurora(revision);
      return;
    }
    ui.Codec? codec;
    ui.Image? image;
    ui.ImmutableBuffer? buffer;
    ui.ImageDescriptor? descriptor;
    ui.Codec? sourceCodec;
    ui.Image? decodedSource;
    try {
      final fileBytes = await File(path).readAsBytes();
      codec = await ui.instantiateImageCodec(
        fileBytes,
        targetWidth: 32,
        targetHeight: 32,
      );
      image = (await codec.getNextFrame()).image;
      final bytes = await image.toByteData(format: ui.ImageByteFormat.rawRgba);
      buffer = await ui.ImmutableBuffer.fromUint8List(fileBytes);
      descriptor = await ui.ImageDescriptor.encoded(buffer);
      final srcW = descriptor.width;
      final srcH = descriptor.height;
      final longest = math.max(srcW, srcH);
      final scale = longest > 1600 ? 1600.0 / longest : 1.0;
      sourceCodec = await descriptor.instantiateCodec(
        targetWidth: math.max(1, (srcW * scale).round()),
        targetHeight: math.max(1, (srcH * scale).round()),
      );
      decodedSource = (await sourceCodec.getNextFrame()).image;
      if (!mounted || revision != _revision || bytes == null) {
        decodedSource.dispose();
        return;
      }
      ({double mean, double stdDev, double p20, double p80, double headerMean})
      analyze(bool darkMode) {
        double lin(double v) => v <= .04045
            ? v / 12.92
            : math.pow((v + .055) / 1.055, 2.4).toDouble();

        final w = image!.width, h = image.height;
        final total = w * h;
        final lumas = <double>[];
        var sum = 0.0;
        final hx1 = (w * 65 ~/ 100).clamp(1, w);
        final hy0 = (h * 6 ~/ 100).clamp(0, h - 1);
        final hy1 = (h * 24 ~/ 100).clamp(hy0 + 1, h);
        var headerSum = 0.0;
        var headerCount = 0;
        for (var y = 0; y < h; y++) {
          for (var x = 0; x < w; x++) {
            final idx = (y * w + x) * 4;
            if (idx + 2 >= bytes.lengthInBytes) continue;
            final sr = bytes.getUint8(idx) / 255.0;
            final sg = bytes.getUint8(idx + 1) / 255.0;
            final sb = bytes.getUint8(idx + 2) / 255.0;
            final (r, g, b) = darkMode
                ? _nightToneMap(sr, sg, sb)
                : (sr * 0.91 + 0.09, sg * 0.91 + 0.09, sb * 0.91 + 0.09);
            final l = .2126 * lin(r) + .7152 * lin(g) + .0722 * lin(b);
            lumas.add(l);
            sum += l;
            if (x < hx1 && y >= hy0 && y < hy1) {
              headerSum += l;
              headerCount++;
            }
          }
        }
        if (lumas.isEmpty || total == 0) {
          final fallback = darkMode ? 0.0 : 1.0;
          return (
            mean: fallback,
            stdDev: 0.0,
            p20: fallback,
            p80: fallback,
            headerMean: fallback,
          );
        }
        final mean = sum / lumas.length;
        var sq = 0.0;
        for (final l in lumas) {
          final d = l - mean;
          sq += d * d;
        }
        final stdDev = math.sqrt(sq / lumas.length);
        lumas.sort();
        final p20 = lumas[(lumas.length * 20 ~/ 100).clamp(0, lumas.length - 1)];
        final p80 = lumas[(lumas.length * 80 ~/ 100).clamp(0, lumas.length - 1)];
        final headerMean = headerCount > 0 ? headerSum / headerCount : mean;
        return (
          mean: mean,
          stdDev: stdDev,
          p20: p20,
          p80: p80,
          headerMean: headerMean,
        );
      }

      Color sampleBottom(bool darkMode) {
        final w = image!.width, h = image.height;
        final x0 = (w * 10 ~/ 100).clamp(0, w - 1);
        final x1 = (w * 90 ~/ 100).clamp(x0 + 1, w);
        final y0 = (h * 82 ~/ 100).clamp(0, h - 1);
        var sr = 0.0, sg = 0.0, sb = 0.0;
        var count = 0;
        for (var y = y0; y < h; y++) {
          for (var x = x0; x < x1; x++) {
            final idx = (y * w + x) * 4;
            if (idx + 2 >= bytes.lengthInBytes) continue;
            final r0 = bytes.getUint8(idx) / 255.0;
            final g0 = bytes.getUint8(idx + 1) / 255.0;
            final b0 = bytes.getUint8(idx + 2) / 255.0;
            final (r, g, b) = darkMode
                ? _nightToneMap(r0, g0, b0)
                : (r0 * 0.91 + 0.09, g0 * 0.91 + 0.09, b0 * 0.91 + 0.09);
            sr += r * 255.0;
            sg += g * 255.0;
            sb += b * 255.0;
            count++;
          }
        }
        if (count == 0) {
          final v = darkMode ? 0 : 255;
          return Color.fromARGB(255, v, v, v);
        }
        return Color.fromARGB(
          255,
          (sr / count).round().clamp(0, 255),
          (sg / count).round().clamp(0, 255),
          (sb / count).round().clamp(0, 255),
        );
      }

      final sampleBytes = bytes.buffer.asUint8List(
        bytes.offsetInBytes,
        bytes.lengthInBytes,
      );
      final sampleW = image.width;
      final sampleH = image.height;
      final light = analyze(false);
      final dark = analyze(true);
      final lightInk = _computeAdaptiveInk(
        sampleBytes,
        sampleW,
        sampleH,
        false,
        widget.tint,
      );
      final darkInk = _computeAdaptiveInk(
        sampleBytes,
        sampleW,
        sampleH,
        true,
        widget.tint,
      );
      final lightNav = sampleBottom(false);
      final darkNav = sampleBottom(true);
      final oldSource = _sourceImage;
      final oldLightToned = _lightTonedImage;
      final oldDarkToned = _darkTonedImage;
      _sourceImage = decodedSource;
      _lightTonedImage = null;
      _darkTonedImage = null;
      _sampleBytes = sampleBytes;
      _sampleW = sampleW;
      _sampleH = sampleH;
      _builtDark = null;
      _builtTint = null;
      _builtScreen = null;
      _auroraBakedScreen = null;
      _disposeLater(oldSource);
      _disposeLater(oldLightToned);
      _disposeLater(oldDarkToned);
      setState(() {
        _lightConflict = light.mean <= .179;
        _darkConflict = dark.mean > .179;
        _lightInkLight = lightInk.light;
        _darkInkLight = darkInk.light;
        _lightInkColor = lightInk.color;
        _darkInkColor = darkInk.color;
        _lightModalInkColor = lightInk.modalColor;
        _darkModalInkColor = darkInk.modalColor;
        _lightToneLight = light.mean > .179;
        _darkToneLight = dark.mean > .179;
        _lightHeaderToneLight = light.headerMean > .179;
        _darkHeaderToneLight = dark.headerMean > .179;
        _lightBusy =
            (light.p80 - light.p20) >= 0.16 ||
            light.stdDev >= 0.11 ||
            light.p20 < 0.28;
        _darkBusy =
            (dark.p80 - dark.p20) >= 0.16 ||
            dark.stdDev >= 0.11 ||
            dark.p80 > 0.24;
        _lightNavRgb = lightNav;
        _darkNavRgb = darkNav;
      });
      _scheduleBlur();
      unawaited(_bakeTonedWallpapers(decodedSource, revision));
    } on Exception {
      decodedSource?.dispose();
      return;
    } finally {
      sourceCodec?.dispose();
      descriptor?.dispose();
      buffer?.dispose();
      image?.dispose();
      codec?.dispose();
    }
  }

  Future<ui.Image?> _renderTonedWallpaper(ui.Image source, bool dark) async {
    final w = source.width;
    final h = source.height;
    if (w <= 0 || h <= 0) return null;
    final rect = Offset.zero & Size(w.toDouble(), h.toDouble());
    ui.FragmentShader? toneShader;
    if (ui.ImageFilter.isShaderFilterSupported) {
      final prog = await _BackdropToneFilter.loadProgram();
      if (prog != null) {
        toneShader = prog.fragmentShader()..setFloat(2, dark ? 1.0 : 0.0);
      }
    }
    final recorder = ui.PictureRecorder();
    final canvas = ui.Canvas(recorder, rect);
    canvas.drawRect(rect, Paint()..color = SingboardColors(dark).page);
    if (toneShader != null) {
      canvas.saveLayer(
        rect,
        Paint()..imageFilter = ui.ImageFilter.shader(toneShader),
      );
      canvas.drawImage(source, Offset.zero, Paint());
      canvas.restore();
    } else {
      canvas.drawImage(
        source,
        Offset.zero,
        Paint()
          ..colorFilter = dark
              ? const ColorFilter.matrix([
                  0.68, 0, 0, 0, 0,
                  0, 0.68, 0, 0, 0,
                  0, 0, 0.68, 0, 0,
                  0, 0, 0, 1, 0,
                ])
              : const ColorFilter.matrix([
                  0.91, 0, 0, 0, 22.95,
                  0, 0.91, 0, 0, 22.95,
                  0, 0, 0.91, 0, 22.95,
                  0, 0, 0, 1, 0,
                ]),
      );
    }
    toneShader?.dispose();
    final picture = recorder.endRecording();
    try {
      return await picture.toImage(w, h);
    } finally {
      picture.dispose();
    }
  }

  Future<void> _bakeTonedWallpapers(ui.Image source, int revision) async {
    ui.Image? lightImg;
    ui.Image? darkImg;
    try {
      final firstDark = _currentDark;
      final first = await _renderTonedWallpaper(source, firstDark);
      if (!mounted || revision != _revision) {
        first?.dispose();
        return;
      }
      if (firstDark) {
        darkImg = first;
      } else {
        lightImg = first;
      }
      if (first != null) {
        final stale = firstDark ? _darkTonedImage : _lightTonedImage;
        setState(() {
          if (firstDark) {
            _darkTonedImage = first;
          } else {
            _lightTonedImage = first;
          }
        });
        _disposeLater(stale);
      }
      final second = await _renderTonedWallpaper(source, !firstDark);
      if (!mounted || revision != _revision) {
        second?.dispose();
        return;
      }
      if (firstDark) {
        lightImg = second;
      } else {
        darkImg = second;
      }
      if (second != null) {
        final stale = firstDark ? _lightTonedImage : _darkTonedImage;
        setState(() {
          if (firstDark) {
            _lightTonedImage = second;
          } else {
            _darkTonedImage = second;
          }
        });
        _disposeLater(stale);
      }
    } on Exception {
      if (!mounted || revision != _revision) {
        if (!identical(lightImg, _lightTonedImage)) lightImg?.dispose();
        if (!identical(darkImg, _darkTonedImage)) darkImg?.dispose();
      }
    }
  }

  void _maybeBakeDefaultAurora() {
    if (_hasCustomWallpaper || _currentScreen.isEmpty || _auroraBakeBusy) {
      return;
    }
    final sizeChanged =
        _auroraBakedScreen == null ||
        (_currentScreen.width - _auroraBakedScreen!.width).abs() > 8 ||
        (_currentScreen.height - _auroraBakedScreen!.height).abs() > 8;
    if (sizeChanged || _lightTonedImage == null || _darkTonedImage == null) {
      unawaited(_bakeDefaultAuroraBackdrops(_currentScreen, _revision));
    }
  }

  Future<ui.Image?> _renderDefaultAuroraBackdrop(Size screen, bool dark) async {
    final longest = math.max(screen.width, screen.height);
    if (longest <= 0) return null;
    final down = longest > 720.0 ? 720.0 / longest : 1.0;
    final w = math.max(1, (screen.width * down).round());
    final h = math.max(1, (screen.height * down).round());
    final rect = Offset.zero & Size(w.toDouble(), h.toDouble());
    final recorder = ui.PictureRecorder();
    final canvas = ui.Canvas(recorder, rect);
    _DefaultAuroraPainter(dark ? 1.0 : 0.0, scale: w / screen.width).paint(
      canvas,
      rect.size,
    );
    final picture = recorder.endRecording();
    try {
      return await picture.toImage(w, h);
    } finally {
      picture.dispose();
    }
  }

  Future<void> _bakeDefaultAuroraBackdrops(Size screen, int revision) async {
    _auroraBakeBusy = true;
    ui.Image? lightImg;
    ui.Image? darkImg;
    try {
      final firstDark = _currentDark;
      final first = await _renderDefaultAuroraBackdrop(screen, firstDark);
      if (!mounted || revision != _revision || _hasCustomWallpaper) {
        first?.dispose();
        return;
      }
      if (firstDark) {
        darkImg = first;
      } else {
        lightImg = first;
      }
      if (first != null) {
        final stale = firstDark ? _darkTonedImage : _lightTonedImage;
        setState(() {
          if (firstDark) {
            _darkTonedImage = first;
          } else {
            _lightTonedImage = first;
          }
          _auroraBakedScreen = screen;
        });
        _disposeLater(stale);
      }
      final second = await _renderDefaultAuroraBackdrop(screen, !firstDark);
      if (!mounted || revision != _revision || _hasCustomWallpaper) {
        second?.dispose();
        return;
      }
      if (firstDark) {
        lightImg = second;
      } else {
        darkImg = second;
      }
      if (second != null) {
        final stale = firstDark ? _lightTonedImage : _darkTonedImage;
        setState(() {
          if (firstDark) {
            _lightTonedImage = second;
          } else {
            _darkTonedImage = second;
          }
          _auroraBakedScreen = screen;
        });
        _disposeLater(stale);
      }
    } on Exception {
      if (!mounted || revision != _revision) {
        if (!identical(lightImg, _lightTonedImage)) lightImg?.dispose();
        if (!identical(darkImg, _darkTonedImage)) darkImg?.dispose();
      }
    } finally {
      _auroraBakeBusy = false;
    }
  }

  Future<List<int>?> _rasterizeAuroraSample(bool dark) async {
    final recorder = ui.PictureRecorder();
    const size = Size(32, 32);
    final canvas = ui.Canvas(recorder, Offset.zero & size);
    _DefaultAuroraPainter(dark ? 1.0 : 0.0, scale: 32.0 / 400.0).paint(canvas, size);
    final picture = recorder.endRecording();
    ui.Image? img;
    try {
      img = await picture.toImage(32, 32);
      final data = await img.toByteData(format: ui.ImageByteFormat.rawRgba);
      if (data == null) return null;
      return data.buffer.asUint8List(data.offsetInBytes, data.lengthInBytes);
    } on Exception {
      return null;
    } finally {
      img?.dispose();
      picture.dispose();
    }
  }

  Future<void> _sampleDefaultAurora(int revision) async {
    _defaultLightSample ??= await _rasterizeAuroraSample(false);
    _defaultDarkSample ??= await _rasterizeAuroraSample(true);
    if (!mounted || revision != _revision) return;
    final lightBytes = _defaultLightSample;
    final darkBytes = _defaultDarkSample;
    if (lightBytes == null || darkBytes == null) return;
    final lightInk = _computeAdaptiveInk(
      lightBytes,
      32,
      32,
      false,
      widget.tint,
      rawSample: true,
    );
    final darkInk = _computeAdaptiveInk(
      darkBytes,
      32,
      32,
      true,
      widget.tint,
      rawSample: true,
    );
    setState(() {
      _lightInkLight = lightInk.light;
      _darkInkLight = darkInk.light;
      _lightInkColor = lightInk.color;
      _darkInkColor = darkInk.color;
      _lightModalInkColor = lightInk.modalColor;
      _darkModalInkColor = darkInk.modalColor;
    });
  }

  void _refreshAdaptiveInk() {
    final bytes = _sampleBytes;
    final ({bool light, Color color, Color modalColor}) lightInk;
    final ({bool light, Color color, Color modalColor}) darkInk;
    if (bytes != null && _sampleW > 0 && _sampleH > 0) {
      lightInk = _computeAdaptiveInk(
        bytes,
        _sampleW,
        _sampleH,
        false,
        widget.tint,
      );
      darkInk = _computeAdaptiveInk(
        bytes,
        _sampleW,
        _sampleH,
        true,
        widget.tint,
      );
    } else if (_defaultLightSample != null && _defaultDarkSample != null) {
      lightInk = _computeAdaptiveInk(
        _defaultLightSample!,
        32,
        32,
        false,
        widget.tint,
        rawSample: true,
      );
      darkInk = _computeAdaptiveInk(
        _defaultDarkSample!,
        32,
        32,
        true,
        widget.tint,
        rawSample: true,
      );
    } else {
      return;
    }
    if (_lightInkLight != lightInk.light ||
        _darkInkLight != darkInk.light ||
        _lightInkColor != lightInk.color ||
        _darkInkColor != darkInk.color ||
        _lightModalInkColor != lightInk.modalColor ||
        _darkModalInkColor != darkInk.modalColor) {
      setState(() {
        _lightInkLight = lightInk.light;
        _darkInkLight = darkInk.light;
        _lightInkColor = lightInk.color;
        _darkInkColor = darkInk.color;
        _lightModalInkColor = lightInk.modalColor;
        _darkModalInkColor = darkInk.modalColor;
      });
    }
  }

  ({bool light, Color color, Color modalColor}) _computeAdaptiveInk(
    List<int> bytes,
    int w,
    int h,
    bool darkMode,
    double tint, {
    bool rawSample = false,
  }) {
    double lin(double v) => v <= .04045
        ? v / 12.92
        : math.pow((v + .055) / 1.055, 2.4).toDouble();
    final t = tint.clamp(0.0, 1.0);
    final ta = darkMode
        ? (0.14 + 0.22 * t + 0.46 * t * t)
        : (0.05 + 0.16 * t + 0.59 * t * t);
    final tr = darkMode ? 0.055 : 1.0;
    final tg = darkMode ? 0.067 : 1.0;
    final tb = darkMode ? 0.102 : 1.0;
    final lumas = <double>[];
    final cx0 = w * 6 ~/ 100;
    final cx1 = math.min(w, math.max(cx0 + 1, w * 94 ~/ 100));
    final cy0 = h * 12 ~/ 100;
    final cy1 = math.min(h, math.max(cy0 + 1, h * 84 ~/ 100));
    var sum = 0.0, sr = 0.0, sg = 0.0, sb = 0.0;
    var pixelCount = 0;
    for (var y = 0; y < h; y++) {
      final inY = y >= cy0 && y < cy1;
      for (var x = 0; x < w; x++) {
        final idx = (y * w + x) * 4;
        if (idx + 2 >= bytes.length) continue;
        final r0 = bytes[idx] / 255.0;
        final g0 = bytes[idx + 1] / 255.0;
        final b0 = bytes[idx + 2] / 255.0;
        final (r, g, b) = rawSample
            ? (r0, g0, b0)
            : darkMode
            ? _nightToneMap(r0, g0, b0)
            : (r0 * 0.91 + 0.09, g0 * 0.91 + 0.09, b0 * 0.91 + 0.09);
        sr += r;
        sg += g;
        sb += b;
        pixelCount++;
        final cr = r * (1 - ta) + tr * ta;
        final cg = g * (1 - ta) + tg * ta;
        final cb = b * (1 - ta) + tb * ta;
        final l = .2126 * lin(cr) + .7152 * lin(cg) + .0722 * lin(cb);
        final weight = (inY && x >= cx0 && x < cx1) ? 2 : 1;
        for (var k = 0; k < weight; k++) {
          lumas.add(l);
          sum += l;
        }
      }
    }
    if (lumas.isEmpty || pixelCount == 0) {
      final fallback = darkMode
          ? const Color(0xFFF3F5FA)
          : const Color(0xFF1C1C1E);
      return (light: darkMode, color: fallback, modalColor: fallback);
    }
    final mean = sum / lumas.length;
    lumas.sort();
    final p30 = lumas[(lumas.length * 30 ~/ 100).clamp(0, lumas.length - 1)];
    final p80 = lumas[(lumas.length * 80 ~/ 100).clamp(0, lumas.length - 1)];
    final isLight = !darkMode
        ? (mean <= 0.34 || p30 < 0.22 || (p30 < 0.30 && (p80 - p30) >= 0.24))
        : true;
    final avgColor = Color.fromARGB(
      255,
      (sr / pixelCount * 255).round().clamp(0, 255),
      (sg / pixelCount * 255).round().clamp(0, 255),
      (sb / pixelCount * 255).round().clamp(0, 255),
    );
    final hsl = HSLColor.fromColor(avgColor);
    final lightColor = HSLColor.fromAHSL(
      1.0,
      hsl.hue,
      math.min(hsl.saturation * 0.18, 0.12),
      darkMode ? 0.968 : 0.975,
    ).toColor();
    final darkColor = HSLColor.fromAHSL(
      1.0,
      hsl.hue,
      math.min(hsl.saturation * 0.30, 0.22),
      0.105,
    ).toColor();
    final color = isLight ? lightColor : darkColor;
    final modalColor = darkMode ? lightColor : darkColor;
    return (light: isLight, color: color, modalColor: modalColor);
  }

  @override
  Widget build(BuildContext context) {
    final dark = Theme.of(context).brightness == Brightness.dark;
    final inkLight = dark ? _darkInkLight : _lightInkLight;
    final inkColor = dark ? _darkInkColor : _lightInkColor;
    Widget body = widget.child;
    if (_hasCustomWallpaper && inkLight == true) {
      body = DefaultTextStyle.merge(
        style: const TextStyle(
          shadows: [
            Shadow(color: Color(0x7D000000), offset: Offset(0, 1), blurRadius: 4.5),
          ],
        ),
        child: body,
      );
    }
    return AnimatedBuilder(
      animation: _themeAnim,
      child: body,
      builder: (_, child) {
        final dm = _themeAnim.value.clamp(0.0, 1.0);
        return GlassScope(
          tint: widget.tint,
          darkMix: dm,
          wallpaperPath: widget.wallpaperPath,
          wallpaperRevision: widget.wallpaperRevision,
          contrastingBackdrop: dark ? _darkConflict : _lightConflict,
          busyBackdrop: dark ? _darkBusy : _lightBusy,
          adaptiveInkLight: inkLight,
          adaptiveInkColor: inkColor,
          lightAdaptiveInkLight: _lightInkLight,
          darkAdaptiveInkLight: _darkInkLight,
          lightAdaptiveInkColor: _lightInkColor,
          darkAdaptiveInkColor: _darkInkColor,
          modalInkColor: dark ? _darkModalInkColor : _lightModalInkColor,
          lightModalInkColor: _lightModalInkColor,
          darkModalInkColor: _darkModalInkColor,
          backdropToneLight: dark ? _darkToneLight : _lightToneLight,
          headerToneLight: dark ? _darkHeaderToneLight : _lightHeaderToneLight,
          navBackdropRgb: dark ? _darkNavRgb : _lightNavRgb,
          sourceWallpaper: _sourceImage,
          lightTonedWallpaper: _lightTonedImage,
          darkTonedWallpaper: _darkTonedImage,
          blurredWallpaper: _blurredImage,
          prevBlurredWallpaper: _prevBlurredImage,
          child: child!,
        );
      },
    );
  }
}

double _glassLensStrength(double tint) =>
    math.pow((1.0 - tint.clamp(0.0, 1.0)), 1.15).toDouble();

typedef _GlassOptics = ({double refraction, double spread, double specular});

_GlassOptics _glassOptics(double tint, {bool floating = true}) {
  final lens = _glassLensStrength(tint);
  if (!floating) return (refraction: lens, spread: lens, specular: lens);
  return (
    refraction: 0.18 + 0.82 * lens,
    spread: 0.16 + 0.84 * lens,
    specular: 0.32 + 0.68 * lens,
  );
}

double _glassBlurSigma(double tint) {
  final t = tint.clamp(0.0, 1.0);
  return 0.45 + 2.55 * t + 15.5 * t * t;
}

double _glassFloatingBlurSigma(double tint) {
  final t = tint.clamp(0.0, 1.0);
  return 0.85 + 2.05 * t + 10.6 * t * t;
}

class _WallpaperGlass extends StatelessWidget {
  final ui.Image image;
  final ui.Image? prevImage;
  final double radius;
  final _GlassOptics? optics;
  final Widget child;

  const _WallpaperGlass({
    required this.image,
    this.prevImage,
    required this.radius,
    this.optics,
    required this.child,
  });

  @override
  Widget build(BuildContext context) {
    final screenSize = MediaQuery.sizeOf(context);
    final scope = GlassScope.of(context);
    final c = SingboardColors.of(context);
    final dm = scope.darkMix;
    final crossfade = prevImage != null && dm > 0.001 && dm < 0.999
        ? (c.dark ? dm : 1.0 - dm)
        : 1.0;
    return _BlurredWallpaperBox(
      image: image,
      prevImage: crossfade < 0.999 ? prevImage : null,
      crossfade: crossfade,
      radius: radius,
      optics: optics,
      darkMix: dm,
      screenSize: screenSize,
      child: RepaintBoundary(child: child),
    );
  }
}

class _BlurredWallpaperBox extends SingleChildRenderObjectWidget {
  final ui.Image image;
  final ui.Image? prevImage;
  final double crossfade;
  final double radius;
  final _GlassOptics? optics;
  final double darkMix;
  final Size screenSize;

  const _BlurredWallpaperBox({
    required this.image,
    this.prevImage,
    this.crossfade = 1.0,
    required this.radius,
    required this.optics,
    required this.darkMix,
    required this.screenSize,
    required super.child,
  });

  @override
  _RenderBlurredWallpaper createRenderObject(BuildContext context) =>
      _RenderBlurredWallpaper(
        image: image,
        prevImage: prevImage,
        crossfade: crossfade,
        radius: radius,
        optics: optics,
        darkMix: darkMix,
        screenSize: screenSize,
      );

  @override
  void updateRenderObject(
    BuildContext context,
    _RenderBlurredWallpaper renderObject,
  ) {
    renderObject
      ..image = image
      ..prevImage = prevImage
      ..crossfade = crossfade
      ..radius = radius
      ..optics = optics
      ..darkMix = darkMix
      ..screenSize = screenSize;
  }
}

class _RenderBlurredWallpaper extends RenderProxyBox {
  static Future<ui.FragmentProgram>? _programFuture;
  static ui.FragmentProgram? _cachedProgram;
  static bool _loadFailed = false;

  _RenderBlurredWallpaper({
    required ui.Image image,
    ui.Image? prevImage,
    double crossfade = 1.0,
    required double radius,
    required _GlassOptics? optics,
    required double darkMix,
    required Size screenSize,
  }) : _image = image,
       _prevImage = prevImage,
       _crossfade = crossfade,
       _radius = radius,
       _optics = optics,
       _darkMix = darkMix,
       _screenSize = screenSize;

  ui.FragmentShader? _shader;
  bool _disposed = false;
  bool _loadingShader = false;
  ui.Picture? _picture;
  Offset? _cachedGlobal;
  Offset? _cachedOffset;
  Size? _cachedSize;
  ui.Image? _cachedImage;
  ui.Image? _cachedPrevImage;
  double? _cachedCrossfade;
  ui.FragmentShader? _cachedShader;
  double? _cachedRadius;
  _GlassOptics? _cachedOptics;
  double? _cachedDarkMix;
  Size? _cachedScreenSize;

  ui.Image _image;
  set image(ui.Image value) {
    if (identical(_image, value)) return;
    _image = value;
    markNeedsPaint();
  }

  ui.Image? _prevImage;
  set prevImage(ui.Image? value) {
    if (identical(_prevImage, value)) return;
    _prevImage = value;
    markNeedsPaint();
  }

  double _crossfade;
  set crossfade(double value) {
    if ((_crossfade - value).abs() < 0.002) return;
    _crossfade = value;
    markNeedsPaint();
  }

  double _radius;
  set radius(double value) {
    if (_radius == value) return;
    _radius = value;
    markNeedsPaint();
  }

  _GlassOptics? _optics;
  set optics(_GlassOptics? value) {
    if (_optics == value) return;
    _optics = value;
    markNeedsPaint();
  }

  double _darkMix;
  set darkMix(double value) {
    if ((_darkMix - value).abs() < 0.002) return;
    _darkMix = value;
    markNeedsPaint();
  }

  Size _screenSize;
  set screenSize(Size value) {
    if (_screenSize == value) return;
    _screenSize = value;
    markNeedsPaint();
  }

  ui.FragmentShader? _obtainShader() {
    if (_disposed || _loadFailed) return null;
    if (_shader != null) return _shader;
    final program = _cachedProgram;
    if (program != null) {
      _shader = program.fragmentShader();
      return _shader;
    }
    if (!_loadingShader) {
      _loadingShader = true;
      (_programFuture ??= ui.FragmentProgram.fromAsset(
        'assets/glass_wallpaper.frag',
      )).then(
        (prog) {
          _cachedProgram = prog;
          _loadingShader = false;
          if (!_disposed && attached) {
            _shader ??= prog.fragmentShader();
            markNeedsPaint();
          }
        },
        onError: (Object _) {
          _loadFailed = true;
          _loadingShader = false;
        },
      );
    }
    return null;
  }

  @override
  bool get alwaysNeedsCompositing => true;

  @override
  void dispose() {
    _disposed = true;
    _picture?.dispose();
    _picture = null;
    _shader?.dispose();
    _shader = null;
    super.dispose();
  }

  ui.Picture? _ensurePicture(Offset offset, Size size) {
    if (_disposed || !attached || !hasSize || size.isEmpty) {
      return null;
    }
    final image = _image;
    final prevImage = _prevImage;
    final crossfade = _crossfade.clamp(0.0, 1.0);
    final imgW = image.width.toDouble();
    final imgH = image.height.toDouble();
    final screenSize = _screenSize;
    if (imgW <= 0 || imgH <= 0 || screenSize.isEmpty) {
      return null;
    }
    final global = localToGlobal(Offset.zero);
    if (!global.dx.isFinite || !global.dy.isFinite) {
      return null;
    }
    if (global.dy + size.height < -32.0 ||
        global.dy > screenSize.height + 32.0 ||
        global.dx + size.width < -32.0 ||
        global.dx > screenSize.width + 32.0) {
      return null;
    }
    final radius = _radius;
    final optics = _optics;
    final darkMix = _darkMix;
    final clampedRadius = math.min(
      radius,
      math.min(size.width, size.height) * 0.5,
    );
    final useShader =
        optics != null &&
        optics.refraction > 0.02 &&
        size.width > 48 &&
        size.height > 48 &&
        clampedRadius >= 6;
    final shader = useShader ? _obtainShader() : null;
    final unchanged =
        _picture != null &&
        _cachedGlobal != null &&
        _cachedOffset == offset &&
        _cachedSize == size &&
        (global.dx - _cachedGlobal!.dx).abs() < 0.01 &&
        (global.dy - _cachedGlobal!.dy).abs() < 0.01 &&
        identical(image, _cachedImage) &&
        identical(prevImage, _cachedPrevImage) &&
        _cachedCrossfade != null &&
        (crossfade - _cachedCrossfade!).abs() < 0.002 &&
        identical(shader, _cachedShader) &&
        _cachedRadius == radius &&
        _cachedOptics == optics &&
        _cachedDarkMix != null &&
        (darkMix - _cachedDarkMix!).abs() < 0.002 &&
        _cachedScreenSize == screenSize;
    if (!unchanged) {
      final scale = math.max(
        screenSize.width / imgW,
        screenSize.height / imgH,
      );
      final drawW = imgW * scale;
      final drawH = imgH * scale;
      final coverLeft = (screenSize.width - drawW) / 2;
      final coverTop = (screenSize.height - drawH) / 2;
      final recorder = ui.PictureRecorder();
      final canvas = ui.Canvas(recorder, offset & size);
      void drawFallbackImage(ui.Image src, double alpha) {
        final sw = src.width.toDouble();
        final sh = src.height.toDouble();
        if (sw <= 0 || sh <= 0) return;
        final sc = math.max(screenSize.width / sw, screenSize.height / sh);
        final dw = sw * sc;
        final dh = sh * sc;
        final cl = (screenSize.width - dw) / 2;
        final ct = (screenSize.height - dh) / 2;
        final dst = Rect.fromLTWH(
          offset.dx + cl - global.dx,
          offset.dy + ct - global.dy,
          dw,
          dh,
        );
        final rrect = RRect.fromRectAndRadius(
          offset & size,
          Radius.circular(clampedRadius),
        );
        canvas.save();
        canvas.clipRRect(rrect);
        final paint = Paint()..filterQuality = FilterQuality.low;
        if (alpha < 0.999) {
          paint.color = Colors.white.withValues(alpha: alpha);
        }
        canvas.drawImageRect(
          src,
          Rect.fromLTWH(0, 0, sw, sh),
          dst,
          paint,
        );
        canvas.restore();
      }
      if (shader != null) {
        if (prevImage != null && crossfade < 0.999) {
          drawFallbackImage(prevImage, 1.0);
        }
        final rim = math.min(
          clampedRadius,
          math.min(22.0, math.min(size.width, size.height) * 0.28),
        );
        final amount = math.min(rim * 0.60, 12.5) * optics!.refraction;
        final spread = 0.065 * optics.spread;
        shader
          ..setFloat(0, size.width)
          ..setFloat(1, size.height)
          ..setFloat(2, coverLeft - global.dx)
          ..setFloat(3, coverTop - global.dy)
          ..setFloat(4, drawW)
          ..setFloat(5, drawH)
          ..setFloat(6, clampedRadius)
          ..setFloat(7, rim)
          ..setFloat(8, amount)
          ..setFloat(9, spread)
          ..setFloat(10, optics.specular)
          ..setFloat(11, darkMix)
          ..setImageSampler(0, image, filterQuality: FilterQuality.low);
        final localRRect = RRect.fromRectAndRadius(
          Offset.zero & size,
          Radius.circular(clampedRadius),
        );
        final paint = Paint()..shader = shader;
        if (prevImage != null && crossfade < 0.999) {
          paint.color = Colors.white.withValues(alpha: crossfade);
        }
        canvas.save();
        canvas.translate(offset.dx, offset.dy);
        canvas.drawRRect(localRRect, paint);
        canvas.restore();
      } else {
        if (prevImage != null && crossfade < 0.999) {
          drawFallbackImage(prevImage, 1.0);
          drawFallbackImage(image, crossfade);
        } else {
          drawFallbackImage(image, 1.0);
        }
      }
      _picture?.dispose();
      _picture = recorder.endRecording();
      _cachedGlobal = global;
      _cachedOffset = offset;
      _cachedSize = size;
      _cachedImage = image;
      _cachedPrevImage = prevImage;
      _cachedCrossfade = crossfade;
      _cachedShader = shader;
      _cachedRadius = radius;
      _cachedOptics = optics;
      _cachedDarkMix = darkMix;
      _cachedScreenSize = screenSize;
    }
    return _picture;
  }

  @override
  void paint(PaintingContext context, Offset offset) {
    if (!size.isEmpty) {
      context.addLayer(_WallpaperGlassLayer(this, offset, size));
    }
    super.paint(context, offset);
  }
}

class _WallpaperGlassLayer extends Layer {
  _WallpaperGlassLayer(this._renderObject, this._offset, this._size);

  final _RenderBlurredWallpaper _renderObject;
  final Offset _offset;
  final Size _size;

  @override
  bool get alwaysNeedsAddToScene => true;

  @override
  void addToScene(ui.SceneBuilder builder) {
    final picture = _renderObject._ensurePicture(_offset, _size);
    if (picture != null) {
      builder.addPicture(Offset.zero, picture);
    }
  }

  @override
  bool findAnnotations<S extends Object>(
    AnnotationResult<S> result,
    Offset localPosition, {
    required bool onlyFirst,
  }) => false;
}

class _GlassFilter extends StatefulWidget {
  final Widget child;
  final double blur, radius, rim, amount, spread, depth, specular, lightShift;
  final double opacity;
  const _GlassFilter({
    required this.child,
    required this.blur,
    this.radius = 32,
    this.rim = 24,
    this.amount = 24,
    this.spread = .06,
    this.depth = 0,
    this.specular = 1.0,
    this.lightShift = 0.0,
    this.opacity = 1.0,
  });

  @override
  State<_GlassFilter> createState() => _GlassFilterState();
}

class _GlassFilterState extends State<_GlassFilter> {
  static Future<ui.FragmentProgram>? _program;
  ui.FragmentShader? _shader;
  bool _attempted = false;

  void _load() async {
    _attempted = true;
    try {
      final program = await (_program ??= ui.FragmentProgram.fromAsset(
        'assets/glass_lens.frag',
      ));
      if (mounted) setState(() => _shader = program.fragmentShader());
    } on Exception {
      return;
    }
  }

  @override
  void dispose() {
    final shader = _shader;
    _shader = null;
    if (shader != null) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        shader.dispose();
      });
    }
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final tint = GlassScope.of(context).tint.clamp(0.0, 1.0);
    final optics = _glassOptics(tint);
    final effectiveAmount = widget.blur > 0
        ? math.min(widget.amount * optics.refraction, widget.rim * 0.72)
        : widget.amount;
    final needsLens = ui.ImageFilter.isShaderFilterSupported;
    if (widget.blur <= 0 &&
        (!needsLens || (effectiveAmount <= 0.05 && widget.specular <= 0.01))) {
      return widget.child;
    }
    ui.FragmentShader? shader;
    if (needsLens) {
      shader = _shader;
      if (shader == null) {
        if (!_attempted) _load();
        if (widget.blur <= 0) return widget.child;
      }
    }
    final opacity = widget.opacity.clamp(0.0, 1.0);
    final saturation = 1.0 + (widget.blur > 0 ? 0.24 + 0.22 * tint : 0.04) * opacity;
    if (shader != null) {
      final darkMix = GlassScope.of(context).darkMix * opacity;
      final effectiveSpecular =
          widget.specular * (widget.blur > 0 ? optics.specular : 1.0);
      final shaderBlur = widget.blur > 2.6 ? 1.2 : widget.blur;
      final preBlur = widget.blur > 2.6
          ? math.sqrt(math.max(0.0, widget.blur * widget.blur - 1.44))
          : 0.0;
      return _GlassLensBackdrop(
        shader: shader,
        density: MediaQuery.devicePixelRatioOf(context),
        radius: widget.radius,
        rim: widget.rim,
        amount: effectiveAmount,
        spread: widget.spread * (widget.blur > 0 ? optics.spread : 1.0),
        depth: widget.depth,
        specular: effectiveSpecular,
        darkMix: darkMix,
        lightShift: widget.lightShift,
        shaderBlur: shaderBlur,
        preBlur: preBlur,
        saturation: saturation,
        squircleN: 2.0,
        child: widget.child,
      );
    }
    final r = .2126 * (1 - saturation),
        g = .7152 * (1 - saturation),
        b = .0722 * (1 - saturation);
    ui.ImageFilter filter = ColorFilter.matrix([
      r + saturation,
      g,
      b,
      0,
      0,
      r,
      g + saturation,
      b,
      0,
      0,
      r,
      g,
      b + saturation,
      0,
      0,
      0,
      0,
      0,
      1,
      0,
    ]);
    if (widget.blur > 0) {
      filter = ui.ImageFilter.compose(
        outer: filter,
        inner: ui.ImageFilter.blur(sigmaX: widget.blur, sigmaY: widget.blur),
      );
    }
    return BackdropFilter(filter: filter, child: widget.child);
  }
}

class _GlassLensBackdrop extends SingleChildRenderObjectWidget {
  const _GlassLensBackdrop({
    required this.shader,
    required this.density,
    required this.radius,
    required this.rim,
    required this.amount,
    required this.spread,
    required this.depth,
    required this.specular,
    required this.darkMix,
    required this.lightShift,
    required this.shaderBlur,
    required this.preBlur,
    required this.saturation,
    required this.squircleN,
    required super.child,
  });

  final ui.FragmentShader shader;
  final double density;
  final double radius;
  final double rim;
  final double amount;
  final double spread;
  final double depth;
  final double specular;
  final double darkMix;
  final double lightShift;
  final double shaderBlur;
  final double preBlur;
  final double saturation;
  final double squircleN;

  @override
  _RenderGlassLensFilter createRenderObject(BuildContext context) =>
      _RenderGlassLensFilter(
        shader: shader,
        density: density,
        radius: radius,
        rim: rim,
        amount: amount,
        spread: spread,
        depth: depth,
        specular: specular,
        darkMix: darkMix,
        lightShift: lightShift,
        shaderBlur: shaderBlur,
        preBlur: preBlur,
        saturation: saturation,
        squircleN: squircleN,
      );

  @override
  void updateRenderObject(
    BuildContext context,
    _RenderGlassLensFilter renderObject,
  ) {
    renderObject
      ..shader = shader
      ..density = density
      ..radius = radius
      ..rim = rim
      ..amount = amount
      ..spread = spread
      ..depth = depth
      ..specular = specular
      ..darkMix = darkMix
      ..lightShift = lightShift
      ..shaderBlur = shaderBlur
      ..preBlur = preBlur
      ..saturation = saturation
      ..squircleN = squircleN;
  }
}

class _RenderGlassLensFilter extends RenderProxyBox {
  _RenderGlassLensFilter({
    required ui.FragmentShader shader,
    required double density,
    required double radius,
    required double rim,
    required double amount,
    required double spread,
    required double depth,
    required double specular,
    required double darkMix,
    required double lightShift,
    required double shaderBlur,
    required double preBlur,
    required double saturation,
    required double squircleN,
  }) : _shader = shader,
       _density = density,
       _radius = radius,
       _rim = rim,
       _amount = amount,
       _spread = spread,
       _depth = depth,
       _specular = specular,
       _darkMix = darkMix,
       _lightShift = lightShift,
       _shaderBlur = shaderBlur,
       _preBlur = preBlur,
       _saturation = saturation,
       _squircleN = squircleN;

  bool _disposed = false;
  bool _dirty = true;
  ui.ImageFilter? _cachedFilter;
  Offset? _cachedGlobal;
  Size? _cachedSize;

  ui.FragmentShader _shader;
  set shader(ui.FragmentShader value) {
    if (identical(_shader, value)) return;
    _shader = value;
    _dirty = true;
    markNeedsPaint();
  }

  double _density;
  set density(double value) {
    if (_density == value) return;
    _density = value;
    _dirty = true;
    markNeedsPaint();
  }

  double _radius;
  set radius(double value) {
    if (_radius == value) return;
    _radius = value;
    _dirty = true;
    markNeedsPaint();
  }

  double _rim;
  set rim(double value) {
    if (_rim == value) return;
    _rim = value;
    _dirty = true;
    markNeedsPaint();
  }

  double _amount;
  set amount(double value) {
    if ((_amount - value).abs() < 0.001) return;
    _amount = value;
    _dirty = true;
    markNeedsPaint();
  }

  double _spread;
  set spread(double value) {
    if ((_spread - value).abs() < 0.0005) return;
    _spread = value;
    _dirty = true;
    markNeedsPaint();
  }

  double _depth;
  set depth(double value) {
    if ((_depth - value).abs() < 0.001) return;
    _depth = value;
    _dirty = true;
    markNeedsPaint();
  }

  double _specular;
  set specular(double value) {
    if ((_specular - value).abs() < 0.001) return;
    _specular = value;
    _dirty = true;
    markNeedsPaint();
  }

  double _darkMix;
  set darkMix(double value) {
    if ((_darkMix - value).abs() < 0.002) return;
    _darkMix = value;
    _dirty = true;
    markNeedsPaint();
  }

  double _lightShift;
  set lightShift(double value) {
    if ((_lightShift - value).abs() < 0.002) return;
    _lightShift = value;
    _dirty = true;
    markNeedsPaint();
  }

  double _shaderBlur;
  set shaderBlur(double value) {
    if ((_shaderBlur - value).abs() < 0.002) return;
    _shaderBlur = value;
    _dirty = true;
    markNeedsPaint();
  }

  double _preBlur;
  set preBlur(double value) {
    if ((_preBlur - value).abs() < 0.002) return;
    _preBlur = value;
    _dirty = true;
    markNeedsPaint();
  }

  double _saturation;
  set saturation(double value) {
    if ((_saturation - value).abs() < 0.002) return;
    _saturation = value;
    _dirty = true;
    markNeedsPaint();
  }

  double _squircleN;
  set squircleN(double value) {
    if (_squircleN == value) return;
    _squircleN = value;
    _dirty = true;
    markNeedsPaint();
  }

  @override
  bool get alwaysNeedsCompositing => child != null;

  @override
  void dispose() {
    _disposed = true;
    _cachedFilter = null;
    super.dispose();
  }

  ui.ImageFilter? _resolveFilter() {
    if (_disposed || !attached || !hasSize || size.isEmpty) {
      return null;
    }
    final global = localToGlobal(Offset.zero);
    if (!global.dx.isFinite || !global.dy.isFinite) {
      return null;
    }
    final unchanged =
        !_dirty &&
        _cachedFilter != null &&
        _cachedGlobal != null &&
        _cachedSize == size &&
        (global.dx - _cachedGlobal!.dx).abs() < 0.01 &&
        (global.dy - _cachedGlobal!.dy).abs() < 0.01;
    if (!unchanged) {
      final d = _density > 0 ? _density : 1.0;
      _shader
        ..setFloat(2, d)
        ..setFloat(3, _radius)
        ..setFloat(4, _rim)
        ..setFloat(5, _amount)
        ..setFloat(6, _spread)
        ..setFloat(7, _depth)
        ..setFloat(8, _specular)
        ..setFloat(9, _darkMix)
        ..setFloat(10, _lightShift)
        ..setFloat(11, _shaderBlur)
        ..setFloat(12, _saturation)
        ..setFloat(13, _squircleN)
        ..setFloat(14, global.dx * d)
        ..setFloat(15, global.dy * d)
        ..setFloat(16, size.width * d)
        ..setFloat(17, size.height * d);
      ui.ImageFilter filter = ui.ImageFilter.shader(_shader);
      if (_preBlur > 0.25) {
        filter = ui.ImageFilter.compose(
          outer: filter,
          inner: ui.ImageFilter.blur(sigmaX: _preBlur, sigmaY: _preBlur),
        );
      }
      _cachedFilter = filter;
      _cachedGlobal = global;
      _cachedSize = size;
      _dirty = false;
    }
    return _cachedFilter;
  }

  @override
  void paint(PaintingContext context, Offset offset) {
    if (child == null) {
      layer = null;
      return;
    }
    assert(needsCompositing);
    final backdropLayer =
        (layer as _GlassLensBackdropLayer?) ?? _GlassLensBackdropLayer(this);
    layer = backdropLayer;
    context.pushLayer(backdropLayer, super.paint, offset);
  }
}

class _GlassLensBackdropLayer extends ContainerLayer {
  _GlassLensBackdropLayer(this._renderObject);

  final _RenderGlassLensFilter _renderObject;

  @override
  bool get alwaysNeedsAddToScene => true;

  @override
  void addToScene(ui.SceneBuilder builder) {
    final filter = _renderObject._resolveFilter();
    if (filter == null) {
      engineLayer = null;
      addChildrenToScene(builder);
      return;
    }
    engineLayer = builder.pushBackdropFilter(
      filter,
      oldLayer: engineLayer as ui.BackdropFilterEngineLayer?,
    );
    addChildrenToScene(builder);
    builder.pop();
  }
}
