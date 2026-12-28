import 'dart:async';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';
import 'package:singboard_native/tailscale_page.dart';
import 'package:singboard_native/tailscale_service.dart';

Map<String, dynamic> ep(String tag) => {
  'endpointTag': tag,
  'backendState': 'Running',
  'canShareFiles': true,
  'userGroups': [
    {
      'peers': [
        for (final n in ['peerA', 'peerB'])
          {
            'stableId': n,
            'canReceiveFiles': true,
            'online': true,
            'hostName': n,
            'sshHostKeys': ['key'],
          },
      ],
    },
  ],
};

void main() {
  for (final ssh in [false, true]) {
    for (final delayed in [false, true]) {
      final feature = ssh ? 'SSH peer' : 'Taildrop endpoint';
      testWidgets('$feature selection with delayed open $delayed', (
        tester,
      ) async {
        tester.view.devicePixelRatio = 1;
        tester.view.physicalSize = const Size(860, 1800);
        addTearDown(tester.view.reset);
        final opening = Completer<int>();
        var controllerTag = 'A';
        final calls = <String>[];
        final controller = TailscaleController(
          requestHandler: (op, args) async {
            if (op != 'drain') calls.add('$op $args');
            if (op == 'open') {
              if (args['tag'] == 'B') return 45;
              if (delayed) return opening.future;
              return 44;
            }
            if (op == 'drain' && controllerTag == 'B') return {'events': []};
            if (op == 'drain')
              return {
                'events': [
                  if (ssh)
                    {'ready': true}
                  else
                    {
                      'data': {
                        'files': [
                          {'name': 'report-A.txt', 'size': 10},
                        ],
                        'receiving': [],
                      },
                    },
                ],
              };
            return null;
          },
        );
        addTearDown(controller.dispose);
        controller.endpoints = [ep('A')];
        controller.selectedEndpointTag = 'A';
        await tester.pumpWidget(
          MaterialApp(home: TailscalePage(controller: controller)),
        );
        Future<void> tap(String text) async {
          await tester.tap(find.text(text).last);
          await tester.pump();
          await tester.pump(const Duration(milliseconds: 300));
          await tester.pump();
        }

        if (ssh) {
          await tap('SSH 终端');
          await tap('连接 SSH');
          await tap('peerB');
          if (delayed) {
            opening.complete(44);
            await tester.pump();
            await tester.pump(const Duration(milliseconds: 300));
          }
          expect(
            tester.widget<Text>(find.text('peerB').last).style?.fontWeight,
            FontWeight.w600,
          );
          expect(find.text('已连接 · xterm-256color'), findsNothing);
          expect(calls, contains('close {handle: 44}'));
        } else {
          await tap('Taildrop');
          if (!delayed) expect(find.text('report-A.txt'), findsOneWidget);
          await tap('peerB');
          final remaining = ep('A');
          (remaining['userGroups'][0]['peers'] as List).removeLast();
          controller.endpoints = [remaining];
          controller.notifyListeners();
          await tester.pump();
          expect(find.text('请选择接收设备'), findsOneWidget);
          controllerTag = 'B';
          controller.endpoints = [ep('B')];
          controller.selectedEndpointTag = 'B';
          controller.notifyListeners();
          await tester.pump();
          if (delayed) opening.complete(44);
          await tester.pump(const Duration(seconds: 1));
          expect(calls, contains('close {handle: 44}'));
          expect(find.text('report-A.txt'), findsNothing);
          expect(calls, contains('open {feed: inbox, tag: B}'));
        }
        await tester.pumpWidget(const SizedBox());
      });
    }
  }

  testWidgets('quick share requires selection even for one recipient and never switches devices', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(860, 1800);
    addTearDown(tester.view.reset);
    const channel = MethodChannel('singboard/config');
    final messenger = tester.binding.defaultBinaryMessenger;
    messenger.setMockMethodCallHandler(channel, (_) async => null);
    addTearDown(() => messenger.setMockMethodCallHandler(channel, null));
    final controller = TailscaleController(requestHandler: (_, _) async => null);
    addTearDown(controller.dispose);
    final single = ep('A');
    (single['userGroups'][0]['peers'] as List).removeLast();
    controller.endpoints = [single];
    controller.selectedEndpointTag = 'A';
    await tester.pumpWidget(MaterialApp(
      home: TaildropQuickShareSheet(
        controller: controller,
        batchDir: 'batch',
        files: const [{'name': 'x', 'size': 1, 'path': 'x'}],
        fromExternal: true,
      ),
    ));
    expect(find.text('请选择接收设备'), findsOneWidget);
    await tester.tap(find.text('peerA').last);
    await tester.pump();
    expect(find.text('发送到 peerA'), findsOneWidget);
    controller.endpoints = [ep('B')];
    controller.selectEndpoint('B');
    await tester.pump();
    expect(find.text('请选择接收设备'), findsOneWidget);
    expect(find.text('发送到 peerB'), findsNothing);
    await tester.pumpWidget(const SizedBox.shrink());
    await tester.pump();
  });
}
