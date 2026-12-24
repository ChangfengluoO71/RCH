import 'package:app/store/models.dart';
import 'package:app/store/library_store.dart';
import 'package:app/ui/reader_page.dart';
import 'package:app/ui/tablet_reader_viewport.dart';
import 'package:flutter/material.dart';

/// Open a book, allowing the reader page to show connection and loading state.
Future<void> openBook(
  BuildContext context,
  BookSource source,
  String path,
  String title, {
  bool openedFromDetails = false,
}) async =>
    _open(context, source, path, title, false, openedFromDetails);

/// Open a book without using an AI-upscaled page cache.
Future<void> openBookNoAi(
  BuildContext context,
  BookSource source,
  String path,
  String title, {
  bool openedFromDetails = false,
}) async =>
    _open(context, source, path, title, true, openedFromDetails);

Future<void> _open(
  BuildContext context,
  BookSource source,
  String path,
  String title,
  bool skipAiCache,
  bool openedFromDetails,
) async {
  final store = LibraryStore.instance;
  final initialPage = store.recordOf(source, path)?.lastPage ?? 0;
  if (!context.mounted) return;
  Navigator.of(context).push(
    adaptiveReaderRoute(
      builder: (_) => ReaderPage(
        path: path,
        title: title,
        source: source,
        initialPage: initialPage,
        skipAiCache: skipAiCache,
        openedFromDetails: openedFromDetails,
      ),
    ),
  );
}
