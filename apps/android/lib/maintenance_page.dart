import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import 'config_page.dart';
import 'glass_ui.dart';
import 'native_stream.dart';

const _channel = MethodChannel('singboard/config');

bool _panelUpdateVisible = false;
bool _coreUpdateVisible = false;

Future<Map<String, dynamic>> checkPanelUpdate(String dir) async {
  final path = await _channel.invokeMethod<String>('installedApk');
  final info = await configRequest(dir, 'check_update', {
    'installed_apk': path,
  });
  return Map<String, dynamic>.from(info);
}

Future<void> showPanelUpdate(
  BuildContext context,
  Map<String, dynamic> info,
) async {
  if (_panelUpdateVisible) return;
  _panelUpdateVisible = true;
  try {
    await showGlassDialog<void>(
      context: context,
      barrierDismissible: false,
      requestFocus: true,
      builder: (_) => _PanelUpdateDialog(info),
    );
  } finally {
    _panelUpdateVisible = false;
  }
}

class _PanelUpdateDialog extends StatefulWidget {
  const _PanelUpdateDialog(this.info);
  final Map<String, dynamic> info;
  @override
  State<_PanelUpdateDialog> createState() => _PanelUpdateDialogState();
}

class _PanelUpdateDialogState extends State<_PanelUpdateDialog> {
  String current = '', message = '';
  String? package;
  int received = 0;
  bool busy = false, polling = false;
  bool cancelling = false;
  String? downloadTicket;
  Timer? timer;

  @override
  void initState() {
    super.initState();
    _channel
        .invokeMethod<String>('version')
        .then((v) {
          if (mounted) setState(() => current = v ?? '');
        })
        .catchError((Object _) {});
  }

  @override
  void dispose() {
    timer?.cancel();
    super.dispose();
  }

  Future<void> install() async {
    if (busy) return;
    setState(() {
      busy = true;
      received = 0;
      message = '';
    });
    try {
      final dir = await configDirectory();
      if (package == null) {
        downloadTicket = DateTime.now().microsecondsSinceEpoch.toString();
        if (mounted) setState(() {});
        timer = Timer.periodic(const Duration(milliseconds: 350), (_) async {
          if (polling) return;
          polling = true;
          try {
            final bytes = await configRequest(dir, 'update_progress') as int;
            if (mounted && busy && package == null)
              setState(() => received = bytes);
          } catch (_) {
            timer?.cancel();
          } finally {
            polling = false;
          }
        });
        package = await configRequest(dir, 'download_update', {
          'version': widget.info['version'],
          'ticket': downloadTicket,
        }) as String;
        timer?.cancel();
        downloadTicket = null;
        if (!mounted || cancelling) return;
        setState(() {});
      }
      message =
          await _channel.invokeMethod<String>('installUpdate', {
            'path': package,
          }) ??
          '';
    } catch (e) {
      message = e is PlatformException
          ? (e.message ?? e.code)
          : e is StateError
          ? e.message
          : e.toString();
    } finally {
      timer?.cancel();
      downloadTicket = null;
      if (mounted)
        setState(() {
          busy = false;
          cancelling = false;
        });
    }
  }

  @override
  Widget build(BuildContext context) {
    final c = SingboardColors.of(context);
    final total = widget.info['size'] as int? ?? 0;
    final published = DateTime.tryParse(
      widget.info['published_at'] as String? ?? '',
    )?.toLocal();
    String mb(int bytes) => (bytes / 1048576).toStringAsFixed(1);
    return PopScope(
      canPop: !busy,
      child: Dialog(
        insetPadding: const EdgeInsets.all(16),
        constraints: const BoxConstraints(maxWidth: 384),
        backgroundColor: Colors.transparent,
        child: SingleChildScrollView(
          child: GlassCard(
            popover: true,
            padding: const EdgeInsets.all(20),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  busy
                      ? '正在更新面板'
                      : widget.info['reinstall'] == true
                      ? '本地面板和官方发布的不同'
                      : '发现新面板版本',
                  style: TextStyle(
                    color: c.ink,
                    fontSize: 18,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                const SizedBox(height: 12),
                for (final entry in [
                  ('当前', current),
                  ('最新', '${widget.info['version']}'),
                  if (published != null)
                    ('发布时间', published.toString().split('.').first),
                  if ((widget.info['mirror'] ?? '').isNotEmpty)
                    ('下载经由', widget.info['mirror'].toString()),
                ])
                  Padding(
                    padding: const EdgeInsets.only(bottom: 5),
                    child: Row(
                      children: [
                        SizedBox(
                          width: 70,
                          child: Text(
                            entry.$1,
                            style: TextStyle(fontSize: 12, color: c.muted),
                          ),
                        ),
                        Expanded(
                          child: Text(
                            entry.$2,
                            style: TextStyle(
                              fontSize: 12,
                              color: c.ink,
                              fontFamily: 'monospace',
                            ),
                          ),
                        ),
                      ],
                    ),
                  ),
                const SizedBox(height: 8),
                if (busy) ...[
                  Text(
                    package != null
                        ? '正在打开系统安装器…'
                        : (received > 0 && received >= total
                              ? '正在校验…'
                              : '下载中… ${mb(received)} MB / ${mb(total)} MB'),
                    style: TextStyle(fontSize: 12, color: c.muted),
                  ),
                  const SizedBox(height: 6),
                  LinearProgressIndicator(
                    value: package == null && total > 0
                        ? (received / total).clamp(0.0, 1.0).toDouble()
                        : null,
                  ),
                  const SizedBox(height: 10),
                ],
                Text(
                  message.isEmpty
                      ? widget.info['reinstall'] == true
                            ? '版本相同，但本地文件和官方发布的文件不同。重新安装会覆盖当前应用。'
                            : '下载并校验后会打开系统安装器，代理服务不受影响。'
                      : message,
                  style: TextStyle(fontSize: 14, color: c.muted),
                ),
                const SizedBox(height: 14),
                SizedBox(
                  width: double.infinity,
                  child: Wrap(
                    alignment: WrapAlignment.end,
                    spacing: 8,
                    runSpacing: 8,
                    children: [
                      TextButton(
                        onPressed: busy
                            ? null
                            : () async {
                                try {
                                  await _channel.invokeMethod<void>(
                                    'openChangelog',
                                  );
                                } catch (e) {
                                  if (mounted)
                                    setState(() => message = e.toString());
                                }
                              },
                        style: TextButton.styleFrom(
                          padding: EdgeInsets.zero,
                          foregroundColor: c.ink,
                        ),
                        child: Row(
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            const Text('查看更新日志'),
                            const SizedBox(width: 4),
                            PanelIcon(
                              'external-link',
                              size: 11,
                              color: c.ink,
                            ),
                          ],
                        ),
                      ),
                      TextButton(
                        autofocus: true,
                        onPressed: !busy
                            ? () => Navigator.pop(context)
                            : downloadTicket == null || cancelling
                            ? null
                            : () async {
                                final ticket = downloadTicket!;
                                setState(() => cancelling = true);
                                try {
                                  await configRequest(
                                    await configDirectory(),
                                    'cancel_update',
                                    {'ticket': ticket},
                                  );
                                } catch (e) {
                                  if (mounted)
                                    setState(() {
                                      message = e.toString();
                                      cancelling = false;
                                    });
                                }
                              },
                        child: Text(
                          busy && package == null
                              ? (cancelling ? '正在取消…' : '取消下载')
                              : '稍后',
                        ),
                      ),
                      FilledButton(
                        onPressed: busy ? null : install,
                        child: Text(
                          package == null
                              ? widget.info['reinstall'] == true
                                    ? '重新安装'
                                    : '立即更新'
                              : '安装已校验的更新',
                        ),
                      ),
                    ],
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class CoreUpdateOutcome {
  CoreUpdateOutcome.fromReply(Map reply)
    : text = reply['text'] as String? ?? '',
      version = reply['version'] as String?,
      restarted = reply['restarted'] as bool?,
      warning = reply['warning'] as String?,
      blocked = reply['blocked'] as String?;

  final String text;
  final String? version;
  final bool? restarted;
  final String? warning;
  final String? blocked;

  bool get installed => version != null && restarted != null;
}

class _CoreUpdateDoneBody extends StatelessWidget {
  const _CoreUpdateDoneBody({
    required this.version,
    required this.restarted,
    required this.warning,
    required this.onClose,
  });
  final String version;
  final bool restarted;
  final String? warning;
  final VoidCallback onClose;

  @override
  Widget build(BuildContext context) {
    final c = SingboardColors.of(context);
    final message = version.isEmpty ? '核心已更新' : '已更新到 $version';
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          '核心更新完成',
          style: TextStyle(
            color: c.ink,
            fontSize: 18,
            fontWeight: FontWeight.w600,
          ),
        ),
        const SizedBox(height: 12),
        Text(
          message,
          style: TextStyle(fontSize: 14, color: c.ink),
        ),
        if (restarted) ...[
          const SizedBox(height: 6),
          Text(
            '核心已自动重启。',
            style: TextStyle(fontSize: 12, color: c.muted),
          ),
        ],
        if (warning case final String text) ...[
          const SizedBox(height: 6),
          Text(text, style: TextStyle(fontSize: 12, color: c.error)),
        ],
        const SizedBox(height: 14),
        SizedBox(
          width: double.infinity,
          child: Wrap(
            alignment: WrapAlignment.end,
            children: [
              FilledButton(
                autofocus: true,
                onPressed: onClose,
                child: const Text('完成'),
              ),
            ],
          ),
        ),
      ],
    );
  }
}

Future<void> showCoreUpdate(
  BuildContext context, {
  required String dir,
  required String summary,
  required String ticket,
  required Map<String, String> values,
  required ValueChanged<CoreUpdateOutcome> onResult,
}) async {
  if (_coreUpdateVisible) return;
  _coreUpdateVisible = true;
  try {
    await showGlassDialog<void>(
      context: context,
      barrierDismissible: false,
      requestFocus: true,
      builder: (_) => _CoreUpdateDialog(
        dir: dir,
        summary: summary,
        ticket: ticket,
        values: values,
        onResult: onResult,
      ),
    );
  } finally {
    _coreUpdateVisible = false;
  }
}

class _CoreUpdateDialog extends StatefulWidget {
  const _CoreUpdateDialog({
    required this.dir,
    required this.summary,
    required this.ticket,
    required this.values,
    required this.onResult,
  });
  final String dir;
  final String summary;
  final String ticket;
  final Map<String, String> values;
  final ValueChanged<CoreUpdateOutcome> onResult;

  @override
  State<_CoreUpdateDialog> createState() => _CoreUpdateDialogState();
}

class _CoreUpdateDialogState extends State<_CoreUpdateDialog> {
  bool busy = false;
  bool polling = false;
  bool cancelling = false;
  bool cancellable = false;
  String phase = '';
  int downloaded = 0;
  int total = 0;
  String progress = '正在准备核心更新…';
  String error = '';
  bool blocked = false;
  CoreUpdateOutcome? completed;
  Timer? timer;

  @override
  void dispose() {
    timer?.cancel();
    super.dispose();
  }

  Future<void> _cancel() async {
    if (!busy || cancelling || !cancellable) return;
    setState(() => cancelling = true);
    try {
      final cancelled = await configRequest(widget.dir, 'cancel_core_update', {
        'ticket': widget.ticket,
      });
      if (mounted && cancelled != true) {
        setState(() {
          cancelling = false;
          cancellable = false;
        });
      }
    } catch (e) {
      if (mounted) {
        setState(() {
          cancelling = false;
          error = e is StateError ? e.message : e.toString();
        });
      }
    }
  }

  Future<void> _confirm() async {
    if (busy) return;
    setState(() {
      busy = true;
      cancelling = false;
      cancellable = false;
      phase = '';
      downloaded = 0;
      total = 0;
      error = '';
      progress = '正在准备核心更新…';
    });
    timer = Timer.periodic(const Duration(milliseconds: 250), (_) async {
      if (polling) return;
      polling = true;
      try {
        final state = await configRequest(widget.dir, 'core_progress_state');
        if (mounted && busy && state is Map) {
          setState(() {
            final text = state['text'];
            if (text is String && text.isNotEmpty) progress = text;
            phase = state['phase'] as String? ?? '';
            downloaded = (state['downloaded'] as num?)?.toInt() ?? 0;
            total = (state['total'] as num?)?.toInt() ?? 0;
            cancellable = state['cancellable'] == true;
            if (!cancellable) cancelling = false;
          });
        }
      } catch (_) {
        timer?.cancel();
      } finally {
        polling = false;
      }
    });
    try {
      final reply = await configRequest(widget.dir, 'tool', {
        'action': blocked ? 'core_stop_update' : 'core_check',
        'values': widget.values,
        'ticket': widget.ticket,
      }) as Map;
      timer?.cancel();
      if (!mounted) return;
      final outcome = CoreUpdateOutcome.fromReply(reply);
      if (outcome.blocked case final String reason) {
        setState(() {
          busy = false;
          cancelling = false;
          cancellable = false;
          blocked = true;
          error = reason;
        });
      } else if (outcome.installed) {
        setState(() {
          busy = false;
          completed = outcome;
        });
      } else {
        Navigator.pop(context);
      }
      widget.onResult(outcome);
    } catch (e) {
      timer?.cancel();
      if (mounted) {
        setState(() {
          busy = false;
          cancelling = false;
          cancellable = false;
          phase = '';
          downloaded = 0;
          total = 0;
          error = e is StateError ? e.message : e.toString();
        });
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final c = SingboardColors.of(context);
    final done = completed;
    final target = widget.values['core']?.trim() ?? '';
    return PopScope(
      canPop: !busy,
      child: Dialog(
        insetPadding: const EdgeInsets.all(16),
        constraints: const BoxConstraints(maxWidth: 384),
        backgroundColor: Colors.transparent,
        child: SingleChildScrollView(
          child: GlassCard(
            popover: true,
            padding: const EdgeInsets.all(20),
            child: done != null
                ? _CoreUpdateDoneBody(
                    version: done.version!,
                    restarted: done.restarted!,
                    warning: done.warning,
                    onClose: () => Navigator.pop(context),
                  )
                : Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  '发现核心更新',
                  style: TextStyle(
                    color: c.ink,
                    fontSize: 18,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                const SizedBox(height: 12),
                Container(
                  width: double.infinity,
                  padding: const EdgeInsets.all(12),
                  decoration: BoxDecoration(
                    color: c.fill,
                    borderRadius: BorderRadius.circular(10),
                  ),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        widget.summary,
                        style: TextStyle(
                          fontSize: 12,
                          color: c.ink,
                          fontFamily: 'monospace',
                        ),
                      ),
                      if (target.isNotEmpty) ...[
                        const SizedBox(height: 4),
                        Text(
                          '目标：$target',
                          style: TextStyle(
                            fontSize: 12,
                            color: c.muted,
                            fontFamily: 'monospace',
                          ),
                        ),
                      ],
                    ],
                  ),
                ),
                const SizedBox(height: 12),
                Text(
                  busy
                      ? progress
                      : blocked
                      ? '核心未更新，仍在使用原版本。新版本可能不再支持当前配置中的部分字段，可以先停止核心并完成更新，修改配置后再启动。已下载的文件会直接使用。'
                      : '如果核心正在运行，更新时会暂时停止服务，替换后自动重启。',
                  style: TextStyle(fontSize: 14, color: c.muted),
                ),
                if (busy) ...[
                  const SizedBox(height: 6),
                  LinearProgressIndicator(
                    value: phase == 'download' && total > 0
                        ? (downloaded / total).clamp(0.0, 1.0).toDouble()
                        : null,
                  ),
                ],
                if (error.isNotEmpty) ...[
                  const SizedBox(height: 8),
                  Text(
                    error,
                    style: TextStyle(
                      fontSize: 12,
                      color: error == '已取消下载' ? c.muted : c.error,
                    ),
                  ),
                ],
                const SizedBox(height: 14),
                SizedBox(
                  width: double.infinity,
                  child: Wrap(
                    alignment: WrapAlignment.end,
                    spacing: 8,
                    runSpacing: 8,
                    children: [
                      TextButton(
                        autofocus: true,
                        onPressed: !busy
                            ? () => Navigator.pop(context)
                            : (cancellable && !cancelling ? _cancel : null),
                        child: Text(
                          !busy
                              ? '稍后'
                              : (cancelling ? '正在取消…' : '取消下载'),
                        ),
                      ),
                      FilledButton(
                        onPressed: busy ? null : _confirm,
                        child: Text(
                          busy
                              ? '更新中…'
                              : (blocked ? '停止核心并更新' : '立即更新'),
                        ),
                      ),
                    ],
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
