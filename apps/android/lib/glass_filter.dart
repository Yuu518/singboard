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
    if (dm <= 0.001) return widget.child;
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
        lerp(1.0, 0.68), 0.0, 0.0, 0, 0,
        0.0, lerp(1.0, 0.68), 0.0, 0, 0,
        0.0, 0.0, lerp(1.0, 0.68), 0, 0,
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
  final bool highContrast;
  final Widget child;
  const GlassEnvironment({
    super.key,
    required this.tint,
    required this.wallpaperPath,
    required this.wallpaperRevision,
    this.highContrast = false,
    required this.child,
  });

  @override
  State<GlassEnvironment> createState() => _GlassEnvironmentState();
}

class _GlassEnvironmentState extends State<GlassEnvironment>
    with TickerProviderStateMixin {
  final _light = ValueNotifier<_GlassLight>((position: Offset.zero, strength: 0));
  int? _lightPointer;
  Offset _lightPosition = Offset.zero;
  late final AnimationController _lightFade = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 110),
    reverseDuration: const Duration(milliseconds: 220),
  )..addListener(_updateLight);

  void _updateLight() {
    _light.value = (position: _lightPosition, strength: _lightFade.value);
  }

  void _releaseLight(PointerEvent event) {
    if (_lightPointer != event.pointer) return;
    _lightPointer = null;
    _lightFade.reverse();
  }

  Color? _lightInkSample;
  Color? _lightInkColor, _darkInkColor;
  Color? _lightModalInkColor;
  Color? _lightNavRgb, _darkNavRgb;
  List<int>? _defaultLightSample;
  List<int>? _defaultDarkSample;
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
    if (MediaQuery.disableAnimationsOf(context)) {
      _lightPointer = null;
      _lightFade.value = 0;
    }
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
      _maybeRebuildBlur();
    }
  }

  @override
  void dispose() {
    _revision++;
    _lightFade.dispose();
    _light.dispose();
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
        final saturation = _glassSaturation(t);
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
                    : null,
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
    _lightInkSample = null;
    _lightInkColor = _darkInkColor = null;
    _lightModalInkColor = null;
    _lightNavRgb = _darkNavRgb = null;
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
                : (r0, g0, b0);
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
      final lightInk = _computeAdaptiveInk(sampleBytes, sampleW, sampleH, false);
      final darkInk = _computeAdaptiveInk(sampleBytes, sampleW, sampleH, true);
      final lightNav = sampleBottom(false);
      final darkNav = sampleBottom(true);
      final oldSource = _sourceImage;
      final oldLightToned = _lightTonedImage;
      final oldDarkToned = _darkTonedImage;
      _sourceImage = decodedSource;
      _lightTonedImage = null;
      _darkTonedImage = null;
      _builtDark = null;
      _builtTint = null;
      _builtScreen = null;
      _auroraBakedScreen = null;
      _disposeLater(oldSource);
      _disposeLater(oldLightToned);
      _disposeLater(oldDarkToned);
      setState(() {
        _lightInkSample = lightInk.sample;
        _lightInkColor = lightInk.color;
        _darkInkColor = darkInk.color;
        _lightModalInkColor = lightInk.modalColor;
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
    if (dark && ui.ImageFilter.isShaderFilterSupported) {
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
              : null,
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
      rawSample: true,
    );
    final darkInk = _computeAdaptiveInk(
      darkBytes,
      32,
      32,
      true,
      rawSample: true,
    );
    setState(() {
      _lightInkSample = lightInk.sample;
      _lightInkColor = lightInk.color;
      _darkInkColor = darkInk.color;
      _lightModalInkColor = lightInk.modalColor;
    });
  }

  ({Color sample, Color color, Color modalColor}) _computeAdaptiveInk(
    List<int> bytes,
    int w,
    int h,
    bool darkMode, {
    bool rawSample = false,
  }) {
    final samples = <(double, Color)>[];
    final cx0 = w * 6 ~/ 100;
    final cx1 = math.min(w, math.max(cx0 + 1, w * 94 ~/ 100));
    final cy0 = h * 12 ~/ 100;
    final cy1 = math.min(h, math.max(cy0 + 1, h * 84 ~/ 100));
    var sr = 0.0, sg = 0.0, sb = 0.0;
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
            : (r0, g0, b0);
        sr += r;
        sg += g;
        sb += b;
        pixelCount++;
        if (darkMode) continue;
        final rgb = Color.from(alpha: 1, red: r, green: g, blue: b);
        final luma = rgb.computeLuminance();
        final weight = (inY && x >= cx0 && x < cx1) ? 2 : 1;
        for (var k = 0; k < weight; k++) {
          samples.add((luma, rgb));
        }
      }
    }
    if (pixelCount == 0) {
      final fallback = darkMode
          ? const Color(0xFFF3F5FA)
          : const Color(0xFF1C1C1E);
      return (sample: Colors.white, color: fallback, modalColor: fallback);
    }
    samples.sort((a, b) => a.$1.compareTo(b.$1));
    final p30 = darkMode ? Colors.black : samples[samples.length * 30 ~/ 100].$2;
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
    return (sample: p30, color: lightColor, modalColor: darkMode ? lightColor : darkColor);
  }

  bool? _useLightInk(double tint) {
    if (widget.highContrast) return false;
    final sample = _lightInkSample;
    if (sample == null) return null;
    final wash = Colors.white.withValues(alpha: GlassScope.lightCardBase(tint));
    return _glassSurface(sample, wash, false).computeLuminance() < .18;
  }

  @override
  Widget build(BuildContext context) {
    final dark = Theme.of(context).brightness == Brightness.dark;
    final lightInk = _useLightInk(widget.tint.clamp(0.0, 1.0));
    final lightColor = lightInk == true ? _lightInkColor : _lightModalInkColor;
    final darkInk = _darkInkColor == null ? null : true;
    final inkLight = dark ? darkInk : lightInk;
    final inkColor = dark ? _darkInkColor : lightColor;
    final still = MediaQuery.disableAnimationsOf(context);
    return AnimatedBuilder(
      animation: _themeAnim,
      child: Listener(
        onPointerDown: still ? null : (event) {
          if (_lightPointer != null) return;
          _lightPointer = event.pointer;
          _lightPosition = event.position;
          _lightFade.forward();
        },
        onPointerMove: still ? null : (event) {
          if (_lightPointer != event.pointer) return;
          _lightPosition = event.position;
          _updateLight();
        },
        onPointerUp: _releaseLight,
        onPointerCancel: _releaseLight,
        child: widget.child,
      ),
      builder: (_, child) {
        final dm = _themeAnim.value.clamp(0.0, 1.0);
        return GlassScope(
          tint: widget.tint,
          darkMix: dm,
          wallpaperPath: widget.wallpaperPath,
          wallpaperRevision: widget.wallpaperRevision,
          adaptiveInkLight: inkLight,
          adaptiveInkColor: inkColor,
          lightAdaptiveInkLight: lightInk,
          darkAdaptiveInkLight: darkInk,
          lightAdaptiveInkColor: lightColor,
          darkAdaptiveInkColor: _darkInkColor,
          modalInkColor: dark ? _darkInkColor : _lightModalInkColor,
          lightModalInkColor: _lightModalInkColor,
          darkModalInkColor: _darkInkColor,
          navBackdropRgb: dark ? _darkNavRgb : _lightNavRgb,
          sourceWallpaper: _sourceImage,
          lightTonedWallpaper: _lightTonedImage,
          darkTonedWallpaper: _darkTonedImage,
          blurredWallpaper: _blurredImage,
          prevBlurredWallpaper: _prevBlurredImage,
          highContrast: widget.highContrast,
          child: child!,
        );
      },
    );
  }
}

typedef _GlassLight = ({Offset position, double strength});

mixin _GlassLightResponse on RenderProxyBox {
  ValueNotifier<_GlassLight>? _source;
  double _shift = 0;
  double _intensity = 0;
  Offset? _lastOrigin;
  bool _lightDirty = false;

  set lightSource(ValueNotifier<_GlassLight>? value) {
    if (_source == value) return;
    if (attached) _source?.removeListener(_onLightChanged);
    _source = value;
    if (attached) _source?.addListener(_onLightChanged);
    markNeedsPaint();
  }

  @override
  void attach(PipelineOwner owner) {
    super.attach(owner);
    _source?.addListener(_onLightChanged);
  }

  @override
  void detach() {
    _source?.removeListener(_onLightChanged);
    super.detach();
  }

  void _onLightChanged() {
    final origin = _lastOrigin;
    if (origin == null || !hasSize || size.isEmpty) return;
    if (_resolveLight(origin)) markNeedsPaint();
  }

  bool _resolveLight(Offset global) {
    _lastOrigin = global;
    final light = _source?.value;
    var intensity = 0.0;
    var shift = 0.0;
    if (light != null && light.strength > 0 && global.isFinite) {
      final delta = light.position - size.center(global);
      final dx = math.max(delta.dx.abs() - size.width / 2, 0.0);
      final dy = math.max(delta.dy.abs() - size.height / 2, 0.0);
      final t = (1 - math.sqrt(dx * dx + dy * dy) / 144).clamp(0.0, 1.0);
      intensity = light.strength * t * t * (3 - 2 * t);
      shift = intensity * (delta.dx / math.max(64.0, size.width / 2)).clamp(-1.0, 1.0);
    }
    if ((intensity - _intensity).abs() < 0.01 && (shift - _shift).abs() < 0.01 &&
        (intensity > 0 || _intensity == 0)) {
      return false;
    }
    _intensity = intensity;
    _shift = shift;
    _lightDirty = true;
    return true;
  }
}

typedef _GlassOptics = ({
  double refraction,
  double spread,
  double specular,
  double squircleN,
  bool floating,
  bool card,
});
typedef _WallpaperMaterial = ({
  ui.Image clear,
  double density,
  Color wash,
  double clarity,
});

_GlassOptics _glassOptics(double tint, {bool floating = true, bool panel = false, bool card = false}) {
  final t = tint.clamp(0.0, 1.0);
  final loss = t * (0.35 + 0.30 * t);
  return (
    floating: floating,
    card: card,
    squircleN: panel ? 2.4 : 2.0,
    refraction: 1.0 - loss * (floating ? 0.85 : 1.0),
    spread: 1.0 - loss * (floating ? 0.92 : 1.1),
    specular: (floating ? 1.0 : 0.81) * (1.0 - t * (0.10 + 0.20 * t) * (floating ? 0.8 : 1.0)),
  );
}

double _glassScatter(double alpha, double darkMix) {
  final u = ((alpha - .82) / .06).clamp(0.0, 1.0);
  return (.14 - .07 * darkMix) * (1 - u * u * (3 - 2 * u));
}

Color _glassSurface(Color sample, Color wash, bool dark) {
  final scatter = _glassScatter(wash.a, dark ? 1 : 0);
  final level = .2126 * sample.r + .7152 * sample.g + .0722 * sample.b;
  final transmission = dark ? 1 - .16 * (level + wash.a) : 1.0;
  double channel(double value, double pigment) {
    final diffuse = (pigment + (2 * value - level - pigment) * scatter).clamp(0.0, 1.0);
    return value * transmission * (1 - wash.a) + diffuse * wash.a;
  }
  return Color.from(
    alpha: 1,
    red: channel(sample.r, wash.r),
    green: channel(sample.g, wash.g),
    blue: channel(sample.b, wash.b),
  );
}

double _glassClarity(double tint) {
  final u = (1.0 - tint * 4.0).clamp(0.0, 1.0);
  return u * u * (3.0 - 2.0 * u);
}

double _glassBlurSigma(double tint) {
  final t = tint.clamp(0.0, 1.0);
  return 0.8 + t * (2.0 + t * (6.4 + 4.8 * t)) - 0.40 * _glassClarity(t);
}

double _glassFloatingBlurSigma(double tint) =>
    0.28 + 0.82 * _glassBlurSigma(tint) - 0.10 * _glassClarity(tint);

double _glassSaturation(double tint) => 1.10 + 0.12 * tint;

class _WallpaperGlass extends StatelessWidget {
  final ui.Image image;
  final ui.Image? prevImage;
  final double radius;
  final _GlassOptics optics;
  final Color wash;
  final Widget child;

  const _WallpaperGlass({
    required this.image,
    this.prevImage,
    required this.radius,
    required this.optics,
    required this.wash,
    required this.child,
  });

  @override
  Widget build(BuildContext context) {
    final screenSize = MediaQuery.sizeOf(context);
    final scope = GlassScope.of(context);
    final dm = scope.darkMix;
    final darkWallpaper = Theme.of(context).brightness == Brightness.dark;
    final crossfade = prevImage != null && dm > 0.001 && dm < 0.999
        ? (darkWallpaper ? dm : 1.0 - dm)
        : 1.0;
    final clear = darkWallpaper ? scope.darkTonedWallpaper : scope.lightTonedWallpaper;
    return _BlurredWallpaperBox(
      material: (
        clear: clear ?? image,
        density: MediaQuery.devicePixelRatioOf(context),
        wash: wash,
        clarity: scope._clarity,
      ),
      image: image,
      prevImage: crossfade < 0.999 ? prevImage : null,
      crossfade: crossfade,
      radius: radius,
      optics: optics,
      darkMix: dm,
      contrast: 0.12,
      screenSize: screenSize,
      child: RepaintBoundary(child: child),
    );
  }
}

class _BlurredWallpaperBox extends SingleChildRenderObjectWidget {
  final ui.Image image;
  final ui.Image? prevImage;
  final double crossfade;
  final _WallpaperMaterial material;
  final double radius;
  final _GlassOptics optics;
  final double darkMix;
  final double contrast;
  final Size screenSize;

  const _BlurredWallpaperBox({
    required this.image,
    this.prevImage,
    this.crossfade = 1.0,
    required this.material,
    required this.radius,
    required this.optics,
    required this.darkMix,
    required this.contrast,
    required this.screenSize,
    required super.child,
  });

  ValueNotifier<_GlassLight>? _lightSource(BuildContext context) =>
      optics.card ? null : context.findAncestorStateOfType<_GlassEnvironmentState>()?._light;

  @override
  _RenderBlurredWallpaper createRenderObject(BuildContext context) =>
      _RenderBlurredWallpaper(
        image: image,
        prevImage: prevImage,
        crossfade: crossfade,
        material: material,
        radius: radius,
        optics: optics,
        darkMix: darkMix,
        contrast: contrast,
        screenSize: screenSize,
      )..lightSource = _lightSource(context);

  @override
  void updateRenderObject(
    BuildContext context,
    _RenderBlurredWallpaper renderObject,
  ) {
    renderObject
      ..lightSource = _lightSource(context)
      ..image = image
      ..prevImage = prevImage
      ..crossfade = crossfade
      ..material = material
      ..radius = radius
      ..optics = optics
      ..darkMix = darkMix
      ..contrast = contrast
      ..screenSize = screenSize;
  }
}

class _RenderBlurredWallpaper extends RenderProxyBox with _GlassLightResponse {
  static Future<ui.FragmentProgram>? _programFuture;
  static ui.FragmentProgram? _cachedProgram;
  static bool _loadFailed = false;

  _RenderBlurredWallpaper({
    required ui.Image image,
    ui.Image? prevImage,
    double crossfade = 1.0,
    required _WallpaperMaterial material,
    required double radius,
    required _GlassOptics optics,
    required double darkMix,
    required double contrast,
    required Size screenSize,
  }) : _image = image,
       _prevImage = prevImage,
       _crossfade = crossfade,
       _material = material,
       _radius = radius,
       _optics = optics,
       _darkMix = darkMix,
       _contrast = contrast,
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
  double? _cachedContrast;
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

  _WallpaperMaterial _material;
  set material(_WallpaperMaterial value) {
    if (_material == value) return;
    _material = value;
    _cachedGlobal = null;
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

  _GlassOptics _optics;
  set optics(_GlassOptics value) {
    if (_optics == value) return;
    _optics = value;
    markNeedsPaint();
  }

  double _contrast;
  set contrast(double value) {
    if (_contrast == value) return;
    _contrast = value;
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
        optics.refraction > 0.02 &&
        size.shortestSide >= 16 &&
        clampedRadius > 0;
    final shader = useShader ? _obtainShader() : null;
    _resolveLight(global);
    final unchanged =
        !_lightDirty &&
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
        _cachedContrast == _contrast &&
        _cachedScreenSize == screenSize;
    if (!unchanged) {
      _lightDirty = false;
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
        final wash = _material.wash;
        if (wash.a > 0.0) {
          canvas.drawRRect(rrect, Paint()..color = wash.withValues(alpha: wash.a * alpha));
        }
      }
      if (shader != null) {
        if (prevImage != null && crossfade < 0.999) {
          drawFallbackImage(prevImage, 1.0);
        }
        final floating = optics.floating;
        final thickness = (size.shortestSide / 240).clamp(0.0, 1.0);
        final panel = optics.squircleN > 2 && clampedRadius < size.shortestSide * .5;
        final rim = math.min(clampedRadius, math.min(
          floating ? 22.0 : (panel ? 18.0 : 16.0),
          size.shortestSide * (floating ? 0.36 : 0.26),
        ));
        final reach = panel ? math.min(rim, 16.0) * .90 : rim;
        final amount = reach * (floating ? 0.60 : 0.49 + 0.05 * thickness) * optics.refraction;
        final spread = (floating ? 0.062 : 0.055) * optics.spread;
        final wash = _material.wash;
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
          ..setFloat(10, optics.specular * (1 + 0.12 * _intensity))
          ..setFloat(11, darkMix)
          ..setFloat(12, _contrast)
          ..setFloat(13, _material.density)
          ..setFloat(14, _shift)
          ..setFloat(15, floating ? 0.22 + 0.14 * thickness : 0.065 + 0.065 * thickness)
          ..setFloat(16, wash.r)
          ..setFloat(17, wash.g)
          ..setFloat(18, wash.b)
          ..setFloat(19, wash.a)
          ..setFloat(20, panel ? optics.squircleN : 2.0)
          ..setFloat(21, _material.clarity)
          ..setFloat(22, floating || size.shortestSide < 48 ? 1 : 0)
          ..setImageSampler(0, image, filterQuality: FilterQuality.low)
          ..setImageSampler(1, _material.clear, filterQuality: FilterQuality.low);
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
      _cachedContrast = _contrast;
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
  final double opacity, contrast, squircleN;
  final bool card, popover;
  final Color wash;
  const _GlassFilter({
    required this.child,
    required this.blur,
    this.radius = 32,
    this.rim = 24,
    this.squircleN = 2.0,
    this.card = false,
    this.popover = false,
    this.amount = 24,
    this.spread = .06,
    this.depth = 0,
    this.specular = 1.0,
    this.lightShift = 0.0,
    this.contrast = 0.14,
    this.wash = Colors.transparent,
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
    final scope = GlassScope.of(context);
    final tint = scope.tint.clamp(0.0, 1.0);
    final optics = _glassOptics(tint);
    final effectiveAmount = widget.blur > 0
        ? math.min(widget.amount * optics.refraction, widget.rim * 0.60)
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
    final visibility = context.dependOnInheritedWidgetOfExactType<_GlassVisibility>()?.opacity ?? 1.0;
    final opacity = widget.opacity.clamp(0.0, 1.0) * visibility;
    final blur = widget.blur * visibility;
    final clarity = widget.blur > 0 && !widget.popover ? scope._clarity : 0.0;
    final saturation = 1.0 +
        (widget.blur > 0 ? _glassSaturation(tint) - 1.0 : 0.04) * opacity;
    if (shader != null) {
      final effectiveSpecular =
          widget.specular * (widget.blur > 0 ? optics.specular : 1.0);
      final prefilter = widget.squircleN <= 2 && blur > 2.6;
      final shaderBlur = prefilter ? 1.2 : blur;
      final preBlur = prefilter
          ? math.sqrt(math.max(0.0, blur * blur - 1.44))
          : 0.0;
      return _GlassLensBackdrop(
        shader: shader,
        lightSource: widget.card ? null : context.findAncestorStateOfType<_GlassEnvironmentState>()?._light,
        clarity: clarity,
        density: MediaQuery.devicePixelRatioOf(context),
        radius: widget.radius,
        rim: widget.rim,
        amount: effectiveAmount * visibility,
        spread: widget.spread * (widget.blur > 0 ? optics.spread : 1.0),
        depth: widget.depth * visibility,
        specular: effectiveSpecular * visibility,
        darkMix: scope.darkMix,
        lightShift: widget.lightShift,
        shaderBlur: shaderBlur,
        preBlur: preBlur,
        saturation: saturation,
        contrast: widget.blur > 0 ? widget.contrast * opacity : 0.0,
        squircleN: widget.squircleN,
        wash: widget.wash,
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
        inner: ui.ImageFilter.blur(sigmaX: blur, sigmaY: blur),
      );
    }
    return BackdropFilter(
      filter: filter,
      child: ColoredBox(color: widget.wash, child: widget.child),
    );
  }
}

class _GlassLensBackdrop extends SingleChildRenderObjectWidget {
  const _GlassLensBackdrop({
    required this.lightSource,
    required this.clarity,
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
    required this.contrast,
    required this.squircleN,
    required this.wash,
    required super.child,
  });

  final ValueNotifier<_GlassLight>? lightSource;
  final double clarity;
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
  final double contrast;
  final double squircleN;
  final Color wash;

  @override
  _RenderGlassLensFilter createRenderObject(BuildContext context) =>
      _RenderGlassLensFilter(
        clarity: clarity,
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
        contrast: contrast,
        squircleN: squircleN,
        wash: wash,
      )..lightSource = lightSource;

  @override
  void updateRenderObject(
    BuildContext context,
    _RenderGlassLensFilter renderObject,
  ) {
    renderObject
      ..lightSource = lightSource
      ..clarity = clarity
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
      ..contrast = contrast
      ..squircleN = squircleN
      ..wash = wash;
  }
}

class _RenderGlassLensFilter extends RenderProxyBox with _GlassLightResponse {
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
    required double contrast,
    required double squircleN,
    required double clarity,
    required Color wash,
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
       _contrast = contrast,
       _squircleN = squircleN,
       _clarity = clarity,
       _wash = wash;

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

  double _contrast;
  set contrast(double value) {
    if (_contrast == value) return;
    _contrast = value;
    _dirty = true;
    markNeedsPaint();
  }

  Color _wash;
  set wash(Color value) {
    if (_wash == value) return;
    _wash = value;
    _dirty = true;
    markNeedsPaint();
  }

  double _clarity;
  set clarity(double value) {
    if (_clarity == value) return;
    _clarity = value;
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
    _resolveLight(global);
    final unchanged =
        !_lightDirty &&
        !_dirty &&
        _cachedFilter != null &&
        _cachedGlobal != null &&
        _cachedSize == size &&
        (global.dx - _cachedGlobal!.dx).abs() < 0.01 &&
        (global.dy - _cachedGlobal!.dy).abs() < 0.01;
    if (!unchanged) {
      _lightDirty = false;
      final d = _density > 0 ? _density : 1.0;
      _shader
        ..setFloat(2, d)
        ..setFloat(3, _radius)
        ..setFloat(4, _rim)
        ..setFloat(5, _amount)
        ..setFloat(6, _spread)
        ..setFloat(7, _shaderBlur > 0 ? _depth * (1 + 0.6 * (size.shortestSide / 240).clamp(0.0, 1.0)) : _depth)
        ..setFloat(8, _specular * (1 + 0.12 * _intensity))
        ..setFloat(9, _darkMix)
        ..setFloat(10, _lightShift + _shift)
        ..setFloat(11, _shaderBlur)
        ..setFloat(12, _saturation)
        ..setFloat(13, _squircleN)
        ..setFloat(14, global.dx * d)
        ..setFloat(15, global.dy * d)
        ..setFloat(16, size.width * d)
        ..setFloat(17, size.height * d)
        ..setFloat(18, _contrast)
        ..setFloat(19, _wash.r)
        ..setFloat(20, _wash.g)
        ..setFloat(21, _wash.b)
        ..setFloat(22, _wash.a)
        ..setFloat(23, _clarity);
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
