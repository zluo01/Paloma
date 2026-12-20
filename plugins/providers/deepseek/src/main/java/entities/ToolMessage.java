package entities;

import com.github.zluo01.paloma.proto.v1.ToolDefinition;
import io.vertx.core.json.JsonObject;
import tools.jackson.core.JacksonException;
import tools.jackson.core.JsonGenerator;
import tools.jackson.databind.SerializationContext;
import tools.jackson.databind.annotation.JsonSerialize;
import tools.jackson.databind.ser.std.StdSerializer;

@JsonSerialize(using = ToolMessage.Serializer.class)
public record ToolMessage(String name, String description, JsonObject parameters) {

  public static ToolMessage from(final ToolDefinition tool) {
    return new ToolMessage(
        tool.getName(), tool.getDescription(), new JsonObject(tool.getParameters()));
  }

  static final class Serializer extends StdSerializer<ToolMessage> {

    Serializer() {
      super(ToolMessage.class);
    }

    @Override
    public void serialize(
        final ToolMessage value, final JsonGenerator gen, final SerializationContext ctxt)
        throws JacksonException {
      gen.writeStartObject();
      gen.writeStringProperty("type", "function");

      gen.writeObjectPropertyStart("function");
      gen.writeStringProperty("name", value.name());
      gen.writeStringProperty("description", value.description());
      gen.writePOJOProperty("parameters", value.parameters());
      gen.writeEndObject();

      gen.writeEndObject();
    }
  }
}
