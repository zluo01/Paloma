package helper;

import io.netty.handler.codec.http.HttpHeaderValues;
import io.vertx.core.Future;
import io.vertx.core.VerticleBase;
import io.vertx.core.buffer.Buffer;
import io.vertx.core.http.HttpHeaders;
import io.vertx.core.http.HttpServer;
import io.vertx.core.http.HttpServerRequest;
import io.vertx.core.json.JsonObject;
import java.io.IOException;
import java.util.function.Consumer;

public final class MockSseVerticle extends VerticleBase {
  // deliberately smaller than a fixture line so SSE chunks split lines mid-buffer
  private static final int CHUNK_SIZE = 100;

  private HttpServer server;

  private volatile Consumer<HttpServerRequest> reply =
      request -> request.response().setStatusCode(500).end("no reply configured");

  @Override
  public Future<?> start() {
    server = vertx.createHttpServer();
    return server
        .requestHandler(request -> request.body().onSuccess(_ -> reply.accept(request)))
        .listen(0);
  }

  public int port() {
    return server.actualPort();
  }

  public void respondWith(final String fixture) {
    reply = request -> stream(request, fixture);
  }

  public void respondWith(final int status, final JsonObject body) {
    reply = request -> request.response().setStatusCode(status).end(body.encode());
  }

  private static void stream(final HttpServerRequest request, final String fixture) {
    final Buffer raw;
    try {
      raw = Fixtures.raw(fixture);
    } catch (IOException | RuntimeException e) {
      request.response().setStatusCode(500).end(String.valueOf(e.getMessage()));
      return;
    }

    final var response =
        request.response().putHeader(HttpHeaders.CONTENT_TYPE, HttpHeaderValues.TEXT_EVENT_STREAM);

    for (var offset = 0; offset < raw.length(); offset += CHUNK_SIZE) {
      response.write(raw.getBuffer(offset, Math.min(offset + CHUNK_SIZE, raw.length())));
    }
    response.end();
  }
}
