import 'dart:async';
import 'dart:convert';
import 'dart:ffi';
import 'dart:io' show InternetAddress;
import 'dart:isolate';

import 'package:ffi/ffi.dart';

bool usesLocalRoot(String endpoint, Map<String, dynamic> preferences) =>
    preferences['nativeRootEnabled'] == true && isLocalEndpoint(endpoint);

bool isLocalEndpoint(String endpoint) {
  final host = Uri.tryParse(endpoint)?.host;
  if (host == null || host.isEmpty) return false;
  return host.toLowerCase() == 'localhost' ||
      (InternetAddress.tryParse(host)?.isLoopback ?? false);
}

final _library = DynamicLibrary.open('libsingboard_core.so');
final _open = _library
    .lookupFunction<
      Pointer<Void> Function(Pointer<Utf8>, Pointer<Utf8>, Bool),
      Pointer<Void> Function(Pointer<Utf8>, Pointer<Utf8>, bool)
    >('sb_stream_open');
final _openLogs = _library
    .lookupFunction<
      Pointer<Void> Function(Pointer<Utf8>, Pointer<Utf8>, Pointer<Utf8>),
      Pointer<Void> Function(Pointer<Utf8>, Pointer<Utf8>, Pointer<Utf8>)
    >('sb_logs_open');
final _drain = _library
    .lookupFunction<
      Pointer<Utf8> Function(Pointer<Void>, Bool),
      Pointer<Utf8> Function(Pointer<Void>, bool)
    >('sb_stream_changes');
final _closePointer = _library.lookup<NativeFunction<Void Function(Pointer<Void>)>>(
  'sb_stream_close',
);
final _close = _closePointer.asFunction<void Function(Pointer<Void>)>();
final _streamFinalizer = NativeFinalizer(_closePointer);
final _free = _library
    .lookupFunction<Void Function(Pointer<Utf8>), void Function(Pointer<Utf8>)>(
      'sb_string_free',
    );

final _connections = _library
    .lookupFunction<
      Pointer<Void> Function(Pointer<Utf8>, Pointer<Utf8>),
      Pointer<Void> Function(Pointer<Utf8>, Pointer<Utf8>)
    >('sb_connections_open');
final _request = _library
    .lookupFunction<
      Pointer<Utf8> Function(Pointer<Utf8>, Pointer<Utf8>, Pointer<Utf8>),
      Pointer<Utf8> Function(Pointer<Utf8>, Pointer<Utf8>, Pointer<Utf8>)
    >('sb_clash_request');
final _configRequest = _library
    .lookupFunction<
      Pointer<Utf8> Function(Pointer<Utf8>, Pointer<Utf8>),
      Pointer<Utf8> Function(Pointer<Utf8>, Pointer<Utf8>)
    >('sb_config_request');

class _FfiWorker {
  SendPort? _sendPort;
  ReceivePort? _receivePort;
  ReceivePort? _exitPort;
  Future<SendPort>? _starting;
  int _nextId = 1;
  final Map<int, Completer<dynamic>> _pending = {};

  Future<SendPort> _ensurePort() {
    final existing = _sendPort;
    if (existing != null) return Future.value(existing);
    return _starting ??= _spawn();
  }

  Future<SendPort> _spawn() async {
    final receive = ReceivePort();
    final exit = ReceivePort();
    final ready = Completer<SendPort>();
    receive.listen((message) {
      if (message is SendPort) {
        _sendPort = message;
        if (!ready.isCompleted) ready.complete(message);
        return;
      }
      if (message is List && message.length == 3) {
        final id = message[0] as int;
        final ok = message[1] as bool;
        final payload = message[2];
        final completer = _pending.remove(id);
        if (completer == null || completer.isCompleted) return;
        if (ok) {
          completer.complete(payload);
        } else {
          completer.completeError(StateError(payload?.toString() ?? '原生调用失败'));
        }
      }
    });
    exit.listen((_) {
      final error = StateError('后台接口线程已退出');
      if (!ready.isCompleted) ready.completeError(error);
      _reset(error);
    });
    _receivePort = receive;
    _exitPort = exit;
    try {
      await Isolate.spawn(
        _ffiWorkerMain,
        receive.sendPort,
        onExit: exit.sendPort,
      );
      return await ready.future;
    } catch (e) {
      _reset(e);
      rethrow;
    }
  }

  void _reset(Object error) {
    _sendPort = null;
    _starting = null;
    _receivePort?.close();
    _receivePort = null;
    _exitPort?.close();
    _exitPort = null;
    final stale = _pending.values.toList();
    _pending.clear();
    for (final completer in stale) {
      if (!completer.isCompleted) {
        completer.completeError(error);
      }
    }
  }

  Future<dynamic> call(List<Object?> args) async {
    final port = await _ensurePort();
    final id = _nextId++;
    final completer = Completer<dynamic>();
    _pending[id] = completer;
    port.send([id, ...args]);
    return completer.future;
  }
}

void _ffiWorkerMain(SendPort mainPort) {
  final inbox = ReceivePort();
  mainPort.send(inbox.sendPort);
  inbox.listen((message) {
    if (message is! List || message.length < 2) return;
    final id = message[0] as int;
    final kind = message[1] as String;
    try {
      final dynamic data;
      if (kind == 'stream') {
        final response = _drain(Pointer<Void>.fromAddress(message[2] as int), message[3] as bool);
        data = response == nullptr ? null : jsonDecode(_takeString(response));
      } else if (kind == 'clash') {
        final endpoint = message[2] as String;
        final secret = message[3] as String;
        final payload = message[4] as String;
        data = using((arena) {
          final response = _request(
            endpoint.toNativeUtf8(allocator: arena),
            secret.toNativeUtf8(allocator: arena),
            payload.toNativeUtf8(allocator: arena),
          );
          final result = jsonDecode(_takeString(response)) as Map<String, dynamic>;
          if (result['error'] case final String error) throw StateError(error);
          return result['data'];
        });
      } else {
        final directory = message[2] as String;
        final payload = message[3] as String;
        data = using((arena) {
          final value = _configRequest(
            directory.toNativeUtf8(allocator: arena),
            payload.toNativeUtf8(allocator: arena),
          );
          final result = jsonDecode(_takeString(value)) as Map;
          if (result['error'] case final String error) throw StateError(error);
          return result['data'];
        });
      }
      mainPort.send([id, true, data]);
    } catch (e) {
      mainPort.send([id, false, e.toString()]);
    }
  });
}

final _worker = _FfiWorker();
final _streamWorker = _FfiWorker();

const _fastClashOps = {
  'summary',
  'proxies',
  'raw_proxies',
  'rules',
  'raw_rules',
  'proxy_providers',
  'rule_providers',
  'version',
  'config',
  'select',
  'set_mode',
  'toggle_rule',
  'disconnect',
  'disconnect_all',
  'disconnect_many',
};

const _fastConfigOps = {
  'root_service_status',
  'load_preferences',
  'save_preferences',
  'list_profiles',
  'read_network_cache',
};

Future<dynamic> clashRequest(
  String endpoint,
  String secret,
  String op, [
  Map<String, dynamic> args = const {},
]) {
  final payload = jsonEncode({'op': op, ...args});
  if (_fastClashOps.contains(op)) {
    return _worker.call(['clash', endpoint, secret, payload]);
  }
  return Isolate.run(
    () => using((arena) {
      final response = _request(
        endpoint.toNativeUtf8(allocator: arena),
        secret.toNativeUtf8(allocator: arena),
        payload.toNativeUtf8(allocator: arena),
      );
      final result = jsonDecode(_takeString(response)) as Map<String, dynamic>;
      if (result['error'] case final String error) throw StateError(error);
      return result['data'];
    }),
  );
}

String _takeString(Pointer<Utf8> pointer) {
  if (pointer == nullptr) throw StateError('Rust 接口未返回数据');
  try {
    return pointer.toDartString();
  } finally {
    _free(pointer);
  }
}

class NativeStream implements Finalizable {
  Pointer<Void> _handle = nullptr;

  NativeStream.connections(String endpoint, String secret) {
    _handle = using(
      (arena) => _connections(
        endpoint.toNativeUtf8(allocator: arena),
        secret.toNativeUtf8(allocator: arena),
      ),
    );
    if (_handle == nullptr) throw const FormatException('端点地址无效');
    _streamFinalizer.attach(this, _handle, detach: this);
  }

  NativeStream.logs(String endpoint, String secret, String level) {
    _handle = using(
      (arena) => _openLogs(
        endpoint.toNativeUtf8(allocator: arena),
        secret.toNativeUtf8(allocator: arena),
        level.toNativeUtf8(allocator: arena),
      ),
    );
    if (_handle == nullptr) throw const FormatException('端点地址无效');
    _streamFinalizer.attach(this, _handle, detach: this);
  }

  NativeStream(String endpoint, String secret, {required bool traffic}) {
    _handle = using(
      (arena) => _open(
        endpoint.toNativeUtf8(allocator: arena),
        secret.toNativeUtf8(allocator: arena),
        traffic,
      ),
    );
    if (_handle == nullptr) throw const FormatException('端点地址无效');
    _streamFinalizer.attach(this, _handle, detach: this);
  }

  bool _reading = false;
  bool _closing = false;

  Future<Map<String, dynamic>?> drain({bool full = true}) async {
    if (_handle == nullptr || _closing || _reading) return null;
    _reading = true;
    try {
      return await _streamWorker.call(['stream', _handle.address, full]) as Map<String, dynamic>?;
    } finally {
      _reading = false;
      if (_closing) close();
    }
  }

  void close() {
    _closing = true;
    if (_handle == nullptr || _reading) return;
    _streamFinalizer.detach(this);
    final handle = _handle;
    _handle = nullptr;
    _close(handle);
  }
}

String readRootStatus() {
  final read = _library
      .lookupFunction<Pointer<Utf8> Function(), Pointer<Utf8> Function()>(
        'sb_root_status',
      );
  return _takeString(read());
}

Future<dynamic> configRequest(
  String directory,
  String op, [
  Map<String, dynamic> args = const {},
]) {
  final payload = jsonEncode({'op': op, ...args});
  if (_fastConfigOps.contains(op)) {
    return _worker.call(['config', directory, payload]);
  }
  return Isolate.run(
    () => using((arena) {
      final value = _configRequest(
        directory.toNativeUtf8(allocator: arena),
        payload.toNativeUtf8(allocator: arena),
      );
      final result = jsonDecode(_takeString(value)) as Map;
      if (result['error'] case final String error) throw StateError(error);
      return result['data'];
    }),
  );
}

Future<Map<String, dynamic>> registrationPreferences(
  String action,
  Map<String, dynamic> previous,
  Future<Map<String, dynamic>> Function() read,
) async {
  if (previous['rootInstallPending'] != true ||
      !const {'root_start', 'root_restart'}.contains(action)) {
    return previous;
  }
  return read();
}

String serviceTarget(Map<String, dynamic> prefs) {
  final apis = (prefs['clashApis'] as List? ?? const []).whereType<Map>();
  final api = apis.where((a) => a['id'] == prefs['activeClashApiId']).firstOrNull ?? apis.firstOrNull;
  if (api == null) return '';
  final manual = api['serviceApi'];
  final local = manual == null && usesLocalRoot(api['url'] as String? ?? '', prefs);
  return jsonEncode([api['id'], manual, if (local) prefs['configPath']]);
}
