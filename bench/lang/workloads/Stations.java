import java.io.BufferedReader;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HashMap;
import java.util.LongSummaryStatistics;

public class Stations {
    public static void main(String[] paths) throws IOException {
        var cities = new HashMap<String, LongSummaryStatistics>();
        for (String path : paths) {
            try (BufferedReader input = Files.newBufferedReader(Path.of(path))) {
                String row;
                while ((row = input.readLine()) != null) {
                    int split = row.indexOf(';');
                    String city = row.substring(0, split);
                    long t = Long.parseLong(row.substring(split + 1).replace(".", ""));
                    cities.computeIfAbsent(city, key -> new LongSummaryStatistics()).accept(t);
                }
            }
        }
        cities.keySet().stream().sorted().forEach(key -> {
            var s = cities.get(key);
            System.out.println(key + " " + s.getCount() + " " + s.getSum()
                    + " " + s.getMin() + " " + s.getMax());
        });
    }
}
